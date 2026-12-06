#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod tray;

use crosec_fan::config::{Config, CurvePoint, FanProfile};
use crosec_fan::ipc::{ipc_call, read_token, IpcRequest, TelemetrySnapshot};
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use std::collections::VecDeque;
use std::env;
use std::fs;
use std::process::Command;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tray::{generate_fan_icon_rgba, TrayController, APP_WINDOW_TITLE};

#[derive(Clone, Copy, PartialEq, Eq)]
enum NavTab {
    Home,
    CustomFan,
    Battery,
    Diagnostics,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FanSubTab {
    Curves,
    Profiles,
    Tuning,
}

const DIAG_ITEMS: &[&str] = &[
    "EC Chip & Version",
    "Temperature Sensors",
    "Battery Information",
    "EC Console Log",
    "Boot Timestamps",
    "Coreboot Log",
    "SPI Flash Info",
    "EC Protocol Info",
    "Power Delivery Log",
];

const BG_DARK: Color32 = Color32::from_rgb(15, 19, 28);
const PANEL_BG: Color32 = Color32::from_rgb(22, 28, 40);
const CARD_BG: Color32 = Color32::from_rgb(29, 37, 52);
const BORDER_COL: Color32 = Color32::from_rgb(48, 59, 80);
const ACCENT: Color32 = Color32::from_rgb(56, 189, 248);
const ACCENT_GREEN: Color32 = Color32::from_rgb(52, 211, 153);
const ACCENT_AMBER: Color32 = Color32::from_rgb(251, 191, 36);
const ACCENT_RED: Color32 = Color32::from_rgb(248, 113, 113);
const TEXT_MUTED: Color32 = Color32::from_rgb(148, 163, 184);

struct ChrultrabookApp {
    tab: NavTab,
    fan_subtab: FanSubTab,
    tray: TrayController,
    snap: TelemetrySnapshot,
    cfg: Config,
    cfg_dirty: bool,
    status_banner: String,
    last_poll: Instant,
    temp_history: VecDeque<f32>,
    rpm_history: VecDeque<f32>,
    dragging_point: Option<usize>,
    new_profile_name: String,
    // Keyboard backlight local slider mirror
    kb_slider: u8,
    kb_synced: bool,
    // Battery controls
    sustain_lower: i32,
    sustain_upper: i32,
    batt_mode_idx: usize,
    charge_limit_ma: u32,
    batt_synced: bool,
    // Diagnostics
    diag_idx: usize,
    diag_output: String,
    // Settings
    minimize_to_tray: bool,
    autostart_enabled: bool,
    ui_scale: f32,
}

impl ChrultrabookApp {
    fn new(cc: &eframe::CreationContext<'_>, start_minimized: bool) -> Self {
        install_cjk_fonts(&cc.egui_ctx);
        apply_dark_theme(&cc.egui_ctx);

        let tray = TrayController::new(!start_minimized);
        tray::platform::spawn_tray_thread(tray.clone(), cc.egui_ctx.clone());

        let mut app = Self {
            tab: NavTab::Home,
            fan_subtab: FanSubTab::Curves,
            tray,
            snap: TelemetrySnapshot::default(),
            cfg: Config::default(),
            cfg_dirty: false,
            status_banner: String::new(),
            last_poll: Instant::now() - Duration::from_secs(10),
            temp_history: VecDeque::with_capacity(120),
            rpm_history: VecDeque::with_capacity(120),
            dragging_point: None,
            new_profile_name: String::new(),
            kb_slider: 50,
            kb_synced: false,
            sustain_lower: 75,
            sustain_upper: 80,
            batt_mode_idx: 0,
            charge_limit_ma: 3000,
            batt_synced: false,
            diag_idx: 0,
            diag_output: "点击上方「刷新诊断」按需采集（零后台轮询）".into(),
            minimize_to_tray: true,
            autostart_enabled: query_autostart_enabled(),
            ui_scale: 1.0,
        };
        app.fetch_config();
        app.poll_snapshot();
        app
    }

    fn fetch_config(&mut self) {
        let tok = read_token();
        if let Ok(resp) = ipc_call(IpcRequest::GetConfig { token: tok }) {
            if let Some(c) = resp.config {
                self.cfg = c;
                self.cfg_dirty = false;
            }
        } else if let Ok(c) = Config::load_or_create(&Config::default_path()) {
            self.cfg = c;
        }
    }

    fn save_config(&mut self, msg: &str) {
        self.cfg.normalize();
        // Sync active profile curve back into profiles list
        if let Some(p) = self.cfg.profiles.iter_mut().find(|p| p.name == self.cfg.active_profile) {
            p.curve = self.cfg.curve.clone();
        }
        let tok = read_token();
        match ipc_call(IpcRequest::SaveConfig { token: tok, config: self.cfg.clone() }) {
            Ok(resp) if resp.ok => {
                self.cfg_dirty = false;
                self.status_banner = msg.to_string();
                self.poll_snapshot();
            }
            Ok(resp) => self.status_banner = format!("保存失败：{}", resp.error),
            Err(e) => self.status_banner = format!("IPC 失败：{e}"),
        }
    }

    fn set_mode(&mut self, mode: &str, fixed: Option<u8>, profile: Option<String>) {
        self.cfg.mode = mode.to_string();
        if let Some(d) = fixed {
            self.cfg.fixed_duty = d;
        }
        if let Some(ref p) = profile {
            self.cfg.select_profile(p);
        }
        let tok = read_token();
        match ipc_call(IpcRequest::SetMode {
            token: tok,
            mode: mode.to_string(),
            fixed_duty: fixed,
            profile,
        }) {
            Ok(resp) if resp.ok => {
                if let Some(c) = resp.config {
                    self.cfg = c;
                }
                self.status_banner = format!("已切换风扇模式 → {}", mode_label(mode));
                self.poll_snapshot();
            }
            Ok(resp) => self.status_banner = format!("切换失败：{}", resp.error),
            Err(e) => self.status_banner = format!("服务未连接：{e}"),
        }
    }

    fn poll_snapshot(&mut self) {
        self.last_poll = Instant::now();
        let tok = read_token();
        match ipc_call(IpcRequest::Snapshot { token: tok }) {
            Ok(resp) if resp.ok => {
                if let Some(snap) = resp.snapshot {
                    if !self.kb_synced {
                        if let Some(kb) = snap.kblight_pct {
                            self.kb_slider = kb;
                            self.kb_synced = true;
                        }
                    }
                    if !self.batt_synced && snap.charge_control.supported {
                        self.batt_mode_idx = match snap.charge_control.mode.as_str() {
                            "idle" => 1,
                            "discharge" => 2,
                            _ => 0,
                        };
                        if snap.charge_control.upper_soc > 0 {
                            self.sustain_lower = snap.charge_control.lower_soc as i32;
                            self.sustain_upper = snap.charge_control.upper_soc as i32;
                        }
                        self.batt_synced = true;
                    }
                    if !self.cfg_dirty {
                        self.cfg.mode = snap.mode.clone();
                        self.cfg.active_profile = snap.active_profile.clone();
                    }
                    let rpm = snap.fans.first().and_then(|f| f.rpm).unwrap_or(0) as f32;
                    if self.temp_history.len() >= 120 {
                        self.temp_history.pop_front();
                    }
                    if self.rpm_history.len() >= 120 {
                        self.rpm_history.pop_front();
                    }
                    self.temp_history.push_back(snap.target_temp_c);
                    self.rpm_history.push_back(rpm);
                    let duty_txt = snap.applied_duty.map(|d| format!("{d}%")).unwrap_or_else(|| "Auto".into());
                    self.tray.set_tooltip(&format!(
                        "Chrultrabook Tools · {:.0}°C · {:.0} RPM ({} {})",
                        snap.target_temp_c, rpm, snap.mode, duty_txt
                    ));
                    self.snap = snap;
                }
            }
            Ok(resp) => {
                self.snap.connected = false;
                self.status_banner = format!("服务返回异常：{}", resp.error);
            }
            Err(e) => {
                self.snap.connected = false;
                if self.status_banner.is_empty() {
                    self.status_banner = format!("CrosEcFan 后台服务未连接：{e}");
                }
            }
        }
    }

    fn render_sidebar(&mut self, ui: &mut egui::Ui) {
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label(RichText::new("Chrultrabook").size(18.0).strong().color(ACCENT));
        });
        ui.horizontal(|ui| {
            ui.add_space(8.0);
            ui.label(RichText::new("Tools · Rust Native").size(11.5).color(TEXT_MUTED));
        });
        ui.add_space(12.0);
        ui.separator();
        ui.add_space(8.0);

        let nav_items = [
            (NavTab::Home, "主页总览 · Home"),
            (NavTab::CustomFan, "风扇曲线 · Custom Fan"),
            (NavTab::Battery, "电池控制 · Battery"),
            (NavTab::Diagnostics, "硬件诊断 · Diagnostics"),
            (NavTab::Settings, "系统设置 · Settings"),
        ];

        for (t, label) in nav_items {
            let active = self.tab == t;
            let fill = if active { Color32::from_rgba_unmultiplied(56, 189, 248, 34) } else { Color32::TRANSPARENT };
            let text_col = if active { ACCENT } else { Color32::from_rgb(218, 226, 238) };
            let btn = egui::Button::new(RichText::new(label).size(13.5).color(text_col))
                .fill(fill)
                .stroke(if active { Stroke::new(1.0_f32, ACCENT) } else { Stroke::NONE })
                .corner_radius(CornerRadius::same(8))
                .min_size(Vec2::new(178.0, 36.0));
            if ui.add(btn).clicked() {
                self.tab = t;
            }
            ui.add_space(4.0);
        }

        ui.with_layout(egui::Layout::bottom_up(egui::Align::LEFT), |ui| {
            ui.add_space(10.0);
            let (dot_col, txt) = if self.snap.connected {
                (ACCENT_GREEN, "CrosEcFan 服务在线")
            } else {
                (ACCENT_RED, "CrosEcFan 服务离线")
            };
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                ui.label(RichText::new("●").color(dot_col).size(12.0));
                ui.label(RichText::new(txt).size(11.5).color(TEXT_MUTED));
            });
            if !self.snap.chip.name.is_empty() {
                ui.horizontal(|ui| {
                    ui.add_space(6.0);
                    ui.label(RichText::new(format!("EC: {}", self.snap.chip.name)).size(11.0).color(TEXT_MUTED));
                });
            }
        });
    }

    fn render_home(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading(RichText::new("系统实时总览").size(20.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("立即刷新").clicked() {
                    self.poll_snapshot();
                }
            });
        });
        ui.add_space(8.0);

        // Top 4 live telemetry cards (matches upstream Mode / CPU / Fan / Duty)
        ui.columns(4, |cols| {
            let mode_str = if self.snap.mode == "curve" {
                format!("曲线 ({})", self.snap.active_profile)
            } else {
                mode_label(&self.snap.mode).to_string()
            };
            metric_card(&mut cols[0], "当前模式 Mode", &mode_str, ACCENT);
            let temp_col = if self.snap.target_temp_c >= 75.0 {
                ACCENT_RED
            } else if self.snap.target_temp_c >= 58.0 {
                ACCENT_AMBER
            } else {
                ACCENT_GREEN
            };
            metric_card(&mut cols[1], "核心温度 SOC", &format!("{:.0} °C", self.snap.target_temp_c), temp_col);
            let fan_txt = if self.snap.fans.is_empty() {
                "N/A".into()
            } else if self.snap.fans.len() == 1 {
                format!("{} RPM", self.snap.fans[0].rpm.unwrap_or(0))
            } else {
                format!(
                    "{} / {}",
                    self.snap.fans[0].rpm.unwrap_or(0),
                    self.snap.fans[1].rpm.unwrap_or(0)
                )
            };
            metric_card(&mut cols[2], "双风扇转速 RPM", &fan_txt, ACCENT);
            let duty_txt = match self.snap.applied_duty {
                Some(d) => format!("{d} %"),
                None => "EC Auto".into(),
            };
            metric_card(&mut cols[3], "输出占空比 PWM", &duty_txt, Color32::from_rgb(192, 132, 252));
        });

        ui.add_space(12.0);

        // 4 Upstream Fan Mode Buttons: Auto / Off / Max / Custom Curve
        card_frame(ui, |ui| {
            ui.label(RichText::new("风扇模式切换 (Fan Controls)").size(14.5).strong());
            ui.add_space(6.0);
            ui.columns(4, |cols| {
                let modes = [
                    ("auto", "Auto · EC 自动", ACCENT_GREEN),
                    ("off", "Off · 停转静音", TEXT_MUTED),
                    ("max", "Max · 100% 满速", ACCENT_RED),
                    ("curve", "Custom · 自定义曲线", ACCENT),
                ];
                for (i, (m, label, col)) in modes.iter().enumerate() {
                    let selected = self.cfg.mode.eq_ignore_ascii_case(m);
                    let fill = if selected {
                        Color32::from_rgba_unmultiplied(col.r(), col.g(), col.b(), 52)
                    } else {
                        PANEL_BG
                    };
                    let btn = egui::Button::new(RichText::new(*label).size(13.5).strong().color(if selected { *col } else { Color32::WHITE }))
                        .fill(fill)
                        .stroke(Stroke::new(if selected { 1.6_f32 } else { 1.0_f32 }, if selected { *col } else { BORDER_COL }))
                        .corner_radius(CornerRadius::same(8))
                        .min_size(Vec2::new(cols[i].available_width(), 44.0));
                    if cols[i].add(btn).clicked() {
                        self.set_mode(m, None, None);
                    }
                }
            });

            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new("快速切换曲线方案：").color(TEXT_MUTED));
                let cur_prof = self.cfg.active_profile.clone();
                let mut picked_prof: Option<String> = None;
                egui::ComboBox::from_id_salt("home_profile_combo")
                    .selected_text(&cur_prof)
                    .show_ui(ui, |ui| {
                        for p in &self.cfg.profiles {
                            if ui.selectable_label(p.name == cur_prof, &p.name).clicked() {
                                picked_prof = Some(p.name.clone());
                            }
                        }
                    });
                if let Some(p) = picked_prof {
                    self.set_mode("curve", None, Some(p));
                }

                ui.add_space(18.0);
                ui.label(RichText::new("定速直调 (Fixed)：").color(TEXT_MUTED));
                let mut fixed = self.cfg.fixed_duty;
                let sl = ui.add(egui::Slider::new(&mut fixed, 0..=100).suffix("%"));
                if sl.changed() {
                    self.cfg.fixed_duty = fixed;
                }
                if sl.drag_stopped() || ui.button("应用定速").clicked() {
                    self.set_mode("fixed", Some(self.cfg.fixed_duty), None);
                }
            });
        });

        ui.add_space(10.0);

        // Keyboard Backlight section (replicates KeyboardSectionComponent)
        card_frame(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("键盘背光亮度 (Keyboard Brightness)").size(14.5).strong());
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(format!("{} %", self.kb_slider)).size(14.5).strong().color(ACCENT));
                });
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let sl = ui.add_sized(
                    [ui.available_width() - 90.0, 22.0],
                    egui::Slider::new(&mut self.kb_slider, 0..=100).step_by(10.0).show_value(false),
                );
                let apply_kb = sl.drag_stopped() || (sl.changed() && !sl.dragged()) || ui.button("设置背光").clicked();
                if apply_kb {
                    let tok = read_token();
                    match ipc_call(IpcRequest::SetKbLight { token: tok, percent: self.kb_slider }) {
                        Ok(r) if r.ok => self.status_banner = format!("键盘背光已设为 {}%", self.kb_slider),
                        Ok(r) => self.status_banner = format!("键盘背光设置失败：{}", r.error),
                        Err(e) => self.status_banner = format!("IPC 错误：{e}"),
                    }
                }
            });
        });

        ui.add_space(10.0);

        // Live Temperature & RPM Graphs + All Sensors Grid
        ui.columns(2, |cols| {
            card_frame(&mut cols[0], |ui| {
                ui.label(RichText::new("实时温度曲线 (SOC °C)").size(13.5).strong());
                ui.add_space(4.0);
                draw_sparkline(ui, &self.temp_history, 25.0, 95.0, ACCENT_AMBER, "°C");
            });
            card_frame(&mut cols[1], |ui| {
                ui.label(RichText::new("实时风扇转速 (Fan 0 RPM)").size(13.5).strong());
                ui.add_space(4.0);
                draw_sparkline(ui, &self.rpm_history, 0.0, 6500.0, ACCENT, "RPM");
            });
        });

        ui.add_space(10.0);
        card_frame(ui, |ui| {
            ui.label(RichText::new("全部 EC 传感器实时读数").size(13.5).strong());
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                for s in &self.snap.sensors {
                    egui::Frame::new()
                        .fill(PANEL_BG)
                        .stroke(Stroke::new(1.0_f32, BORDER_COL))
                        .corner_radius(CornerRadius::same(6))
                        .inner_margin(egui::Margin::symmetric(12, 6))
                        .show(ui, |ui| {
                            ui.label(RichText::new(&s.name).size(11.5).color(TEXT_MUTED));
                            ui.label(RichText::new(format!("{} °C", s.temp_c)).size(15.0).strong().color(Color32::WHITE));
                        });
                }
            });
        });
    }

    fn render_custom_fan(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading(RichText::new("自定义风扇曲线 · Custom Fan Curves").size(20.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                for (sub, lbl) in [
                    (FanSubTab::Tuning, "参数与传感器"),
                    (FanSubTab::Profiles, "方案管理 Profiles"),
                    (FanSubTab::Curves, "曲线画布 Curves"),
                ] {
                    if ui.selectable_label(self.fan_subtab == sub, RichText::new(lbl).size(13.5)).clicked() {
                        self.fan_subtab = sub;
                    }
                }
            });
        });
        ui.add_space(8.0);

        match self.fan_subtab {
            FanSubTab::Curves => {
                // Toolbar matching upstream FanCurvesComponent: profile selector + Save + Save and Apply
                ui.horizontal(|ui| {
                    ui.label("当前方案：");
                    let cur = self.cfg.active_profile.clone();
                    let mut switch_to = None;
                    egui::ComboBox::from_id_salt("curve_prof_sel")
                        .selected_text(&cur)
                        .show_ui(ui, |ui| {
                            for p in &self.cfg.profiles {
                                if ui.selectable_label(p.name == cur, &p.name).clicked() {
                                    switch_to = Some(p.name.clone());
                                }
                            }
                        });
                    if let Some(name) = switch_to {
                        self.cfg.select_profile(&name);
                        self.cfg_dirty = true;
                    }
                    ui.add_space(10.0);
                    if ui.button("＋ 新增节点").clicked() {
                        let next_t = self.cfg.curve.last().map(|p| (p.temp_c + 5.0).min(95.0)).unwrap_or(50.0);
                        let next_d = self.cfg.interpolate_duty(next_t);
                        self.cfg.curve.push(CurvePoint { temp_c: next_t, duty: next_d });
                        self.cfg.curve.sort_by(|a, b| a.temp_c.total_cmp(&b.temp_c));
                        self.cfg_dirty = true;
                    }
                    if ui.button("保存 Save").clicked() {
                        self.save_config("风扇曲线已保存");
                    }
                    let apply_btn = egui::Button::new(RichText::new("保存并立即启用 (Save & Apply)").color(Color32::BLACK).strong())
                        .fill(ACCENT)
                        .corner_radius(CornerRadius::same(6));
                    if ui.add(apply_btn).clicked() {
                        self.cfg.mode = "curve".into();
                        self.save_config("风扇曲线已保存并切换生效");
                    }
                });

                ui.add_space(8.0);
                card_frame(ui, |ui| {
                    ui.label(RichText::new("鼠标左键直接拖拽蓝色控制点调整温度与占空比 · 红点为当前实时工况").size(12.0).color(TEXT_MUTED));
                    ui.add_space(6.0);
                    self.draw_interactive_curve_canvas(ui);
                });

                ui.add_space(8.0);
                card_frame(ui, |ui| {
                    ui.label(RichText::new("曲线节点精确微调").size(13.5).strong());
                    ui.add_space(4.0);
                    let mut remove_idx: Option<usize> = None;
                    egui::Grid::new("curve_pts_grid").striped(true).spacing([14.0, 5.0]).show(ui, |ui| {
                        ui.label(RichText::new("#").color(TEXT_MUTED));
                        ui.label(RichText::new("温度 (°C)").color(TEXT_MUTED));
                        ui.label(RichText::new("占空比 (%)").color(TEXT_MUTED));
                        ui.label("");
                        ui.end_row();
                        let len = self.cfg.curve.len();
                        for (i, pt) in self.cfg.curve.iter_mut().enumerate() {
                            ui.label(format!("{}", i + 1));
                            if ui.add(egui::DragValue::new(&mut pt.temp_c).range(25.0..=95.0).speed(0.5).suffix(" °C")).changed() {
                                self.cfg_dirty = true;
                            }
                            if ui.add(egui::DragValue::new(&mut pt.duty).range(0..=100).speed(1).suffix(" %")).changed() {
                                self.cfg_dirty = true;
                            }
                            if len > 2 && ui.small_button("删除").clicked() {
                                remove_idx = Some(i);
                            }
                            ui.end_row();
                        }
                    });
                    if let Some(idx) = remove_idx {
                        self.cfg.curve.remove(idx);
                        self.cfg_dirty = true;
                    }
                });
            }
            FanSubTab::Profiles => {
                card_frame(ui, |ui| {
                    ui.label(RichText::new("风扇配置文件列表 (Fan Profiles)").size(14.5).strong());
                    ui.add_space(8.0);
                    let mut action: Option<(&str, String)> = None;
                    for prof in &self.cfg.profiles {
                        let is_active = prof.name == self.cfg.active_profile;
                        egui::Frame::new()
                            .fill(if is_active { Color32::from_rgba_unmultiplied(56, 189, 248, 25) } else { PANEL_BG })
                            .stroke(Stroke::new(1.0_f32, if is_active { ACCENT } else { BORDER_COL }))
                            .corner_radius(CornerRadius::same(8))
                            .inner_margin(egui::Margin::symmetric(12, 8))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(&prof.name).size(14.5).strong());
                                    ui.label(RichText::new(format!("({} 个控制点)", prof.curve.len())).color(TEXT_MUTED));
                                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                        if self.cfg.profiles.len() > 1 && ui.button("删除").clicked() {
                                            action = Some(("delete", prof.name.clone()));
                                        }
                                        if ui.button("启用此方案").clicked() {
                                            action = Some(("apply", prof.name.clone()));
                                        }
                                    });
                                });
                            });
                        ui.add_space(6.0);
                    }
                    if let Some((act, name)) = action {
                        match act {
                            "apply" => self.set_mode("curve", None, Some(name)),
                            "delete" => {
                                self.cfg.profiles.retain(|p| p.name != name);
                                if self.cfg.active_profile == name {
                                    let first = self.cfg.profiles[0].name.clone();
                                    self.cfg.select_profile(&first);
                                }
                                self.save_config(&format!("已删除方案 {name}"));
                            }
                            _ => {}
                        }
                    }

                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        ui.label("基于当前曲线新建方案：");
                        ui.text_edit_singleline(&mut self.new_profile_name);
                        if ui.button("创建并保存").clicked() {
                            let n = self.new_profile_name.trim().to_string();
                            if !n.is_empty() && !self.cfg.profiles.iter().any(|p| p.name == n) {
                                self.cfg.profiles.push(FanProfile {
                                    name: n.clone(),
                                    curve: self.cfg.curve.clone(),
                                });
                                self.cfg.active_profile = n.clone();
                                self.new_profile_name.clear();
                                self.save_config(&format!("已创建方案 {n}"));
                            }
                        }
                    });
                });
            }
            FanSubTab::Tuning => {
                card_frame(ui, |ui| {
                    ui.label(RichText::new("温控跟踪传感器与平滑保护参数").size(14.5).strong());
                    ui.add_space(8.0);
                    ui.label(RichText::new("参与风扇温控计算的传感器（全不选则取所有传感器最高温）：").color(TEXT_MUTED));
                    ui.horizontal_wrapped(|ui| {
                        let names: Vec<String> = if self.snap.sensors.is_empty() {
                            vec!["SOC".into(), "DDR".into(), "Charger".into(), "Regulator".into()]
                        } else {
                            self.snap.sensors.iter().map(|s| s.name.clone()).collect()
                        };
                        for name in names {
                            let mut checked = self.cfg.sensors.iter().any(|s| s.eq_ignore_ascii_case(&name));
                            if ui.checkbox(&mut checked, &name).changed() {
                                if checked {
                                    self.cfg.sensors.push(name);
                                } else {
                                    self.cfg.sensors.retain(|s| !s.eq_ignore_ascii_case(&name));
                                }
                                self.cfg_dirty = true;
                            }
                        }
                    });

                    ui.add_space(10.0);
                    egui::Grid::new("tuning_grid").spacing([18.0, 8.0]).show(ui, |ui| {
                        ui.label("降温迟滞带宽 (Hysteresis)");
                        if ui.add(egui::Slider::new(&mut self.cfg.hysteresis_c, 0.0..=10.0).suffix(" °C")).changed() {
                            self.cfg_dirty = true;
                        }
                        ui.end_row();

                        ui.label("单步降速上限 (防风扇拉锯)");
                        if ui.add(egui::Slider::new(&mut self.cfg.max_step_down, 1..=25).suffix(" %/tick")).changed() {
                            self.cfg_dirty = true;
                        }
                        ui.end_row();

                        ui.label("紧急满转温度 (100% 强制保护)");
                        if ui.add(egui::Slider::new(&mut self.cfg.emergency_temp_c, 75.0..=98.0).suffix(" °C")).changed() {
                            self.cfg_dirty = true;
                        }
                        ui.end_row();

                        ui.label("后台 IOCTL 轮询周期 (0 子进程)");
                        if ui.add(egui::Slider::new(&mut self.cfg.poll_interval_ms, 500..=5000).suffix(" ms")).changed() {
                            self.cfg_dirty = true;
                        }
                        ui.end_row();
                    });

                    ui.add_space(10.0);
                    if ui.button("保存参数并立即生效").clicked() {
                        self.save_config("温控参数已热更新生效");
                    }
                });
            }
        }
    }

    fn draw_interactive_curve_canvas(&mut self, ui: &mut egui::Ui) {
        let desired_size = Vec2::new(ui.available_width(), 240.0);
        let (rect, response) = ui.allocate_exact_size(desired_size, Sense::click_and_drag());
        let painter = ui.painter_at(rect);

        let pad_l = 42.0;
        let pad_r = 16.0;
        let pad_t = 14.0;
        let pad_b = 26.0;
        let plot = Rect::from_min_max(
            Pos2::new(rect.left() + pad_l, rect.top() + pad_t),
            Pos2::new(rect.right() - pad_r, rect.bottom() - pad_b),
        );

        painter.rect_filled(rect, CornerRadius::same(8), PANEL_BG);
        painter.rect_stroke(plot, CornerRadius::ZERO, Stroke::new(1.0_f32, BORDER_COL), egui::StrokeKind::Outside);

        let t_min = 25.0f32;
        let t_max = 95.0f32;
        let to_pos = |t: f32, d: f32| -> Pos2 {
            let x = plot.left() + ((t - t_min) / (t_max - t_min)).clamp(0.0, 1.0) * plot.width();
            let y = plot.bottom() - (d / 100.0).clamp(0.0, 1.0) * plot.height();
            Pos2::new(x, y)
        };
        let from_pos = |p: Pos2| -> (f32, u8) {
            let t = t_min + ((p.x - plot.left()) / plot.width()).clamp(0.0, 1.0) * (t_max - t_min);
            let d = (1.0 - ((p.y - plot.top()) / plot.height()).clamp(0.0, 1.0)) * 100.0;
            ((t * 2.0).round() / 2.0, d.round().clamp(0.0, 100.0) as u8)
        };

        // Grid lines
        for d in [0, 25, 50, 75, 100] {
            let y = to_pos(t_min, d as f32).y;
            painter.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], Stroke::new(0.6_f32, Color32::from_rgb(38, 47, 65)));
            painter.text(Pos2::new(rect.left() + 6.0, y), egui::Align2::LEFT_CENTER, format!("{d}%"), egui::FontId::proportional(11.0), TEXT_MUTED);
        }
        for t in [30, 40, 50, 60, 70, 80, 90] {
            let x = to_pos(t as f32, 0.0).x;
            painter.line_segment([Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())], Stroke::new(0.6_f32, Color32::from_rgb(38, 47, 65)));
            painter.text(Pos2::new(x, rect.bottom() - 10.0), egui::Align2::CENTER_CENTER, format!("{t}°C"), egui::FontId::proportional(11.0), TEXT_MUTED);
        }

        // Curve polyline
        if self.cfg.curve.len() >= 2 {
            let pts: Vec<Pos2> = self.cfg.curve.iter().map(|p| to_pos(p.temp_c, p.duty as f32)).collect();
            for pair in pts.windows(2) {
                painter.line_segment([pair[0], pair[1]], Stroke::new(2.4_f32, ACCENT));
            }
        }

        // Mouse drag interaction
        if response.drag_started() {
            if let Some(pos) = response.interact_pointer_pos() {
                let mut best: Option<(usize, f32)> = None;
                for (i, pt) in self.cfg.curve.iter().enumerate() {
                    let dist = to_pos(pt.temp_c, pt.duty as f32).distance(pos);
                    if dist < 18.0 && best.map_or(true, |b| dist < b.1) {
                        best = Some((i, dist));
                    }
                }
                self.dragging_point = best.map(|b| b.0);
            }
        }
        if response.dragged() {
            if let (Some(idx), Some(pos)) = (self.dragging_point, response.interact_pointer_pos()) {
                if idx < self.cfg.curve.len() {
                    let (new_t, new_d) = from_pos(pos);
                    let lo = if idx > 0 { self.cfg.curve[idx - 1].temp_c + 1.0 } else { t_min };
                    let hi = if idx + 1 < self.cfg.curve.len() { self.cfg.curve[idx + 1].temp_c - 1.0 } else { t_max };
                    self.cfg.curve[idx].temp_c = new_t.clamp(lo, hi);
                    self.cfg.curve[idx].duty = new_d;
                    self.cfg_dirty = true;
                }
            }
        }
        if response.drag_stopped() {
            self.dragging_point = None;
        }

        // Draw control handles
        for (i, pt) in self.cfg.curve.iter().enumerate() {
            let p = to_pos(pt.temp_c, pt.duty as f32);
            let active = self.dragging_point == Some(i);
            painter.circle_filled(p, if active { 7.0 } else { 5.5 }, if active { Color32::WHITE } else { ACCENT });
            painter.circle_stroke(p, if active { 7.0 } else { 5.5 }, Stroke::new(1.5_f32, BG_DARK));
            if active {
                painter.text(
                    Pos2::new(p.x, p.y - 16.0),
                    egui::Align2::CENTER_CENTER,
                    format!("{:.0}°C → {}%", pt.temp_c, pt.duty),
                    egui::FontId::proportional(11.5),
                    Color32::WHITE,
                );
            }
        }

        // Live operating point indicator
        if self.snap.target_temp_c > 0.0 {
            let live_d = self.snap.applied_duty.unwrap_or_else(|| self.cfg.interpolate_duty(self.snap.target_temp_c)) as f32;
            let lp = to_pos(self.snap.target_temp_c, live_d);
            painter.line_segment([Pos2::new(lp.x, plot.top()), Pos2::new(lp.x, plot.bottom())], Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(248, 113, 113, 90)));
            painter.circle_filled(lp, 5.0, ACCENT_RED);
            painter.circle_stroke(lp, 8.0, Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(248, 113, 113, 140)));
        }
    }

    fn render_battery(&mut self, ui: &mut egui::Ui) {
        ui.heading(RichText::new("电池状态与充电保护 · Battery Controls").size(20.0).strong());
        ui.add_space(8.0);

        if let Some(b) = self.snap.battery.clone() {
            ui.columns(4, |cols| {
                metric_card(&mut cols[0], "当前电量", &format!("{:.1}%", b.charge_pct), ACCENT_GREEN);
                metric_card(&mut cols[1], "电池健康度", &format!("{:.1}%", b.health_pct), ACCENT);
                metric_card(&mut cols[2], "实时功率", &format!("{:+.2} W", b.power_w), ACCENT_AMBER);
                metric_card(&mut cols[3], "循环次数", &format!("{} 次", b.cycle_count), Color32::WHITE);
            });
            ui.add_space(8.0);
            card_frame(ui, |ui| {
                let st = if b.charging { "正在充电 (Charging)" } else if b.discharging { "放电中 (Discharging)" } else { "稳态 / 已满 (Idle)" };
                ui.label(format!(
                    "型号：{} ({}) · 化学体系：{} · AC 接入：{} · 状态：{}",
                    b.model, b.manufacturer, b.chemistry, if b.ac_present { "是" } else { "否" }, st
                ));
                ui.label(RichText::new(format!(
                    "容量：{} / {} mAh（设计容量 {} mAh）· 电压：{} mV · 电流：{} mA",
                    b.remaining_mah, b.last_full_mah, b.design_cap_mah, b.voltage_mv, b.current_ma
                )).color(TEXT_MUTED));
            });
        } else {
            card_frame(ui, |ui| {
                ui.label(RichText::new("暂未读取到电池数据（请确认 CrosEcFan 服务在线）").color(TEXT_MUTED));
            });
        }

        ui.add_space(10.0);
        card_frame(ui, |ui| {
            ui.label(RichText::new("电池充电上限养护 (Charge Sustainer)").size(14.5).strong());
            ui.label(RichText::new(format!(
                "当前 EC 状态：mode={} · 养护区间={}..{}%",
                self.snap.charge_control.mode, self.snap.charge_control.lower_soc, self.snap.charge_control.upper_soc
            )).size(12.0).color(TEXT_MUTED));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label("下限 (%)：");
                ui.add(egui::DragValue::new(&mut self.sustain_lower).range(20..=95));
                ui.label("上限 (%)：");
                ui.add(egui::DragValue::new(&mut self.sustain_upper).range(30..=100));
                if ui.button("应用养护上限").clicked() {
                    let lo = self.sustain_lower.min(self.sustain_upper - 2).clamp(20, 95) as i8;
                    let hi = self.sustain_upper.clamp(30, 100) as i8;
                    let tok = read_token();
                    match ipc_call(IpcRequest::SetChargeControl { token: tok, mode: "normal".into(), lower: lo, upper: hi }) {
                        Ok(r) if r.ok => { self.status_banner = format!("已启用电池养护 {lo}% ~ {hi}%"); self.poll_snapshot(); }
                        Ok(r) => self.status_banner = format!("设置失败：{}", r.error),
                        Err(e) => self.status_banner = format!("IPC 失败：{e}"),
                    }
                }
                if ui.button("关闭上限（恢复 100%）").clicked() {
                    let tok = read_token();
                    match ipc_call(IpcRequest::SetChargeControl { token: tok, mode: "normal".into(), lower: -1, upper: -1 }) {
                        Ok(r) if r.ok => { self.status_banner = "已关闭电池养护上限，恢复满充".into(); self.poll_snapshot(); }
                        Ok(r) => self.status_banner = format!("设置失败：{}", r.error),
                        Err(e) => self.status_banner = format!("IPC 失败：{e}"),
                    }
                }
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label("电池工作模式 (Battery Mode)：");
                let modes = ["normal", "idle", "discharge"];
                let labels = ["Normal (正常)", "Idle (停充旁路)", "Discharge (强制放电)"];
                egui::ComboBox::from_id_salt("batt_mode_cb")
                    .selected_text(labels[self.batt_mode_idx])
                    .show_ui(ui, |ui| {
                        for (i, l) in labels.iter().enumerate() {
                            ui.selectable_value(&mut self.batt_mode_idx, i, *l);
                        }
                    });
                if ui.button("应用模式").clicked() {
                    let tok = read_token();
                    let m = modes[self.batt_mode_idx].to_string();
                    match ipc_call(IpcRequest::SetChargeControl { token: tok, mode: m.clone(), lower: -1, upper: -1 }) {
                        Ok(r) if r.ok => { self.status_banner = format!("电池模式已切换为 {m}"); self.poll_snapshot(); }
                        Ok(r) => self.status_banner = format!("设置失败：{}", r.error),
                        Err(e) => self.status_banner = format!("IPC 失败：{e}"),
                    }
                }
            });

            ui.add_space(8.0);
            ui.horizontal(|ui| {
                ui.label("充电电流限制 (mA)：");
                ui.add(egui::DragValue::new(&mut self.charge_limit_ma).range(500..=10000).speed(100));
                if ui.button("应用电流上限").clicked() {
                    let tok = read_token();
                    match ipc_call(IpcRequest::SetChargeCurrentLimit { token: tok, ma: self.charge_limit_ma }) {
                        Ok(r) if r.ok => self.status_banner = format!("充电电流上限已设为 {} mA", self.charge_limit_ma),
                        Ok(r) => self.status_banner = format!("设置失败：{}", r.error),
                        Err(e) => self.status_banner = format!("IPC 失败：{e}"),
                    }
                }
            });
        });
    }

    fn render_diagnostics(&mut self, ui: &mut egui::Ui) {
        ui.heading(RichText::new("硬件与 EC 诊断 · Diagnostics").size(20.0).strong());
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("diag_select")
                .width(240.0)
                .selected_text(DIAG_ITEMS[self.diag_idx])
                .show_ui(ui, |ui| {
                    for (i, item) in DIAG_ITEMS.iter().enumerate() {
                        ui.selectable_value(&mut self.diag_idx, i, *item);
                    }
                });
            if ui.button("刷新诊断 (Run)").clicked() {
                let kind = DIAG_ITEMS[self.diag_idx].to_string();
                let tok = read_token();
                match ipc_call(IpcRequest::RunDiag { token: tok, kind: kind.clone() }) {
                    Ok(r) if r.ok => {
                        self.diag_output = r.text.unwrap_or_default();
                        self.status_banner = format!("已采集诊断：{kind}");
                    }
                    Ok(r) => self.diag_output = format!("Error: {}", r.error),
                    Err(e) => self.diag_output = format!("IPC Error: {e}"),
                }
            }
            if ui.button("复制输出 (Copy)").clicked() {
                ui.ctx().copy_text(self.diag_output.clone());
                self.status_banner = "诊断输出已复制到剪贴板".into();
            }
        });
        ui.add_space(8.0);
        card_frame(ui, |ui| {
            egui::ScrollArea::both().auto_shrink([false, false]).show(ui, |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut self.diag_output)
                        .font(egui::TextStyle::Monospace)
                        .desired_width(f32::INFINITY)
                        .interactive(true),
                );
            });
        });
    }

    fn render_settings(&mut self, ui: &mut egui::Ui) {
        ui.heading(RichText::new("程序与托盘设置 · Settings").size(20.0).strong());
        ui.add_space(8.0);

        card_frame(ui, |ui| {
            if ui.checkbox(&mut self.autostart_enabled, "开机自动静默启动到系统托盘（零 UAC 弹窗、零 WebView2）").changed() {
                match set_autostart_enabled(self.autostart_enabled) {
                    Ok(()) => self.status_banner = if self.autostart_enabled { "已开启托盘开机自启".into() } else { "已关闭托盘开机自启".into() },
                    Err(e) => {
                        self.autostart_enabled = !self.autostart_enabled;
                        self.status_banner = format!("修改自启失败：{e}");
                    }
                }
            }
            ui.add_space(6.0);
            ui.checkbox(&mut self.minimize_to_tray, "点击窗口右上角关闭按钮时最小化到系统托盘");
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label("界面缩放比例 (Zoom)：");
                for (scale, lbl) in [(0.9, "90%"), (1.0, "100%"), (1.15, "115%"), (1.25, "125%"), (1.5, "150%")] {
                    if ui.selectable_label((self.ui_scale - scale).abs() < 0.02, lbl).clicked() {
                        self.ui_scale = scale;
                        ui.ctx().set_pixels_per_point(scale);
                    }
                }
            });
            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);
            ui.label(RichText::new(format!("配置文件路径：{}", Config::default_path().display())).color(TEXT_MUTED));
            ui.label(RichText::new("架构说明：硬件温控主循环由 SYSTEM 级 Windows 服务 CrosEcFan 独立守护，关闭或退出本 GUI 窗口后风扇曲线依然 24/7 运行。").color(TEXT_MUTED));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if ui.button("打开配置目录").clicked() {
                    #[cfg(windows)]
                    let _ = Command::new("explorer.exe").arg(Config::data_dir()).spawn();
                }
                if ui.button("立即最小化到托盘").clicked() {
                    tray::platform::hide_app_window(ui.ctx(), &self.tray);
                }
            });
        });
    }
}

impl eframe::App for ChrultrabookApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Intercept window close -> minimize to tray unless Quit was chosen in tray menu
        if ctx.input(|i| i.viewport().close_requested()) {
            if self.minimize_to_tray && !self.tray.want_quit.load(Ordering::Relaxed) {
                ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                tray::platform::hide_app_window(ctx, &self.tray);
                return;
            }
        }

        // Sync tray quick-switch mode back to GUI state
        let pending = self.tray.pending_mode.lock().ok().and_then(|mut pm| pm.take());
        if let Some(m) = pending {
            self.cfg.mode = m;
            self.poll_snapshot();
        }

        // Only poll & repaint when window is visible -> 0.0% CPU while minimized to tray!
        let visible = self.tray.window_visible.load(Ordering::Relaxed);
        if visible {
            if self.last_poll.elapsed() >= Duration::from_millis(1500) {
                self.poll_snapshot();
            }
            ctx.request_repaint_after(Duration::from_millis(1500));
        }

        egui::SidePanel::left("nav_panel")
            .exact_width(198.0)
            .frame(egui::Frame::new().fill(PANEL_BG).inner_margin(egui::Margin::same(8)))
            .show(ctx, |ui| self.render_sidebar(ui));

        if !self.status_banner.is_empty() {
            egui::TopBottomPanel::bottom("status_bar")
                .frame(egui::Frame::new().fill(PANEL_BG).inner_margin(egui::Margin::symmetric(12, 6)))
                .show(ctx, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&self.status_banner).size(12.0).color(ACCENT));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.small_button("×").clicked() {
                                self.status_banner.clear();
                            }
                        });
                    });
                });
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(BG_DARK).inner_margin(egui::Margin::same(16)))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| match self.tab {
                    NavTab::Home => self.render_home(ui),
                    NavTab::CustomFan => self.render_custom_fan(ui),
                    NavTab::Battery => self.render_battery(ui),
                    NavTab::Diagnostics => self.render_diagnostics(ui),
                    NavTab::Settings => self.render_settings(ui),
                });
            });
    }
}

fn mode_label(mode: &str) -> &'static str {
    match mode.to_ascii_lowercase().as_str() {
        "auto" => "Auto (EC 自动)",
        "off" => "Off (停转)",
        "max" => "Max (100% 满速)",
        "fixed" => "Fixed (定速)",
        _ => "Custom (自定义曲线)",
    }
}

fn card_frame(ui: &mut egui::Ui, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(CARD_BG)
        .stroke(Stroke::new(1.0_f32, BORDER_COL))
        .corner_radius(CornerRadius::same(10))
        .inner_margin(egui::Margin::same(12))
        .show(ui, add_contents);
}

fn metric_card(ui: &mut egui::Ui, title: &str, value: &str, color: Color32) {
    card_frame(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.label(RichText::new(title).size(11.5).color(TEXT_MUTED));
        ui.add_space(4.0);
        ui.label(RichText::new(value).size(19.0).strong().color(color));
    });
}

fn draw_sparkline(ui: &mut egui::Ui, data: &VecDeque<f32>, min_v: f32, max_v: f32, col: Color32, unit: &str) {
    let size = Vec2::new(ui.available_width(), 92.0);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(6), PANEL_BG);

    if data.len() >= 2 {
        let step_x = rect.width() / (data.len().saturating_sub(1).max(1) as f32);
        let pts: Vec<Pos2> = data
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let x = rect.left() + i as f32 * step_x;
                let norm = ((*v - min_v) / (max_v - min_v)).clamp(0.0, 1.0);
                let y = rect.bottom() - 6.0 - norm * (rect.height() - 16.0);
                Pos2::new(x, y)
            })
            .collect();
        for pair in pts.windows(2) {
            painter.line_segment([pair[0], pair[1]], Stroke::new(2.0_f32, col));
        }
    }
    if let Some(last) = data.back() {
        painter.text(
            Pos2::new(rect.right() - 8.0, rect.top() + 10.0),
            egui::Align2::RIGHT_TOP,
            format!("{:.0} {unit}", last),
            egui::FontId::proportional(11.5),
            col,
        );
    }
}

fn install_cjk_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let candidates = [
        r"C:\Windows\Fonts\msyh.ttc",
        r"C:\Windows\Fonts\simhei.ttf",
        "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
    ];
    for p in candidates {
        if let Ok(bytes) = fs::read(p) {
            fonts.font_data.insert("cjk".to_owned(), Arc::new(egui::FontData::from_owned(bytes)));
            fonts.families.entry(egui::FontFamily::Proportional).or_default().insert(0, "cjk".to_owned());
            fonts.families.entry(egui::FontFamily::Monospace).or_default().push("cjk".to_owned());
            break;
        }
    }
    ctx.set_fonts(fonts);
}

fn apply_dark_theme(ctx: &egui::Context) {
    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = BG_DARK;
    visuals.panel_fill = PANEL_BG;
    visuals.widgets.noninteractive.bg_fill = CARD_BG;
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(36, 46, 66);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(48, 62, 88);
    visuals.widgets.active.bg_fill = Color32::from_rgb(56, 189, 248);
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(56, 189, 248, 70);
    visuals.selection.stroke = Stroke::new(1.0_f32, ACCENT);
    ctx.set_visuals(visuals);
}

fn query_autostart_enabled() -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        Command::new("reg.exe")
            .args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "ChrultrabookToolsRust"])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

fn set_autostart_enabled(enable: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let exe = env::current_exe().map_err(|e| e.to_string())?;
        let out = if enable {
            let val = format!("\"{}\" --tray", exe.display());
            Command::new("reg.exe")
                .args(["add", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "ChrultrabookToolsRust", "/t", "REG_SZ", "/d", &val, "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
        } else {
            Command::new("reg.exe")
                .args(["delete", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run", "/v", "ChrultrabookToolsRust", "/f"])
                .creation_flags(CREATE_NO_WINDOW)
                .output()
        }
        .map_err(|e| e.to_string())?;
        if out.status.success() { Ok(()) } else { Err(String::from_utf8_lossy(&out.stderr).into_owned()) }
    }
    #[cfg(not(windows))]
    {
        let _ = enable;
        Ok(())
    }
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = env::args().collect();
    let start_minimized = args.iter().any(|a| a == "--tray" || a == "--minimized");

    let icon = egui::IconData {
        rgba: generate_fan_icon_rgba(),
        width: 32,
        height: 32,
    };

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_WINDOW_TITLE)
            .with_inner_size([920.0, 620.0])
            .with_min_inner_size([740.0, 500.0])
            .with_visible(!start_minimized)
            .with_icon(Arc::new(icon)),
        ..Default::default()
    };

    eframe::run_native(
        APP_WINDOW_TITLE,
        options,
        Box::new(move |cc| Ok(Box::new(ChrultrabookApp::new(cc, start_minimized)))),
    )
}
