#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod memlog;
mod tray;

use crosec_fan::config::{Config, CurvePoint, FanProfile};
use crosec_fan::hid_kb::{
    self, apply_kb_snapshot_sync, compute_fade_steps, evaluate_idle_dim, HotkeyBrightnessState,
    IdleDimAction, KbHotkey,
};
use crosec_fan::ipc::{ipc_call, read_token, IpcRequest, TelemetrySnapshot};
use eframe::egui::{self, Color32, CornerRadius, Pos2, Rect, RichText, Sense, Stroke, Vec2};
use std::collections::VecDeque;
use std::env;
use std::fs;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};
use tray::{app_icon_rgba_128, TrayController, APP_WINDOW_TITLE, ICON_128_RGBA};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Lang {
    Zh,
    En,
}

impl Lang {
    fn from_str(s: &str) -> Self {
        if s.eq_ignore_ascii_case("en") { Lang::En } else { Lang::Zh }
    }
    fn code(self) -> &'static str {
        match self { Lang::Zh => "zh", Lang::En => "en" }
    }
    fn t<'a>(self, zh: &'a str, en: &'a str) -> &'a str {
        match self { Lang::Zh => zh, Lang::En => en }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ThemeMode {
    System,
    Light,
    Dark,
}

impl ThemeMode {
    fn from_str(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "light" => ThemeMode::Light,
            "dark" => ThemeMode::Dark,
            _ => ThemeMode::System,
        }
    }
    fn code(self) -> &'static str {
        match self {
            ThemeMode::System => "system",
            ThemeMode::Light => "light",
            ThemeMode::Dark => "dark",
        }
    }
    fn is_dark(self, system_dark: bool) -> bool {
        match self {
            ThemeMode::System => system_dark,
            ThemeMode::Light => false,
            ThemeMode::Dark => true,
        }
    }
}

#[derive(Clone, Copy)]
struct Palette {
    canvas: Color32,
    sidebar: Color32,
    card: Color32,
    subtle: Color32,
    hover: Color32,
    border_subtle: Color32,
    border_strong: Color32,
    grid_line: Color32,
    text_primary: Color32,
    text_secondary: Color32,
    text_muted: Color32,
    blue: Color32,
    green: Color32,
    amber: Color32,
    rose: Color32,
    violet: Color32,
}

impl Palette {
    const fn dark() -> Self {
        Self {
            canvas: Color32::from_rgb(17, 18, 20),       // #111214
            sidebar: Color32::from_rgb(22, 23, 27),      // #16171B
            card: Color32::from_rgb(27, 29, 34),         // #1B1D22
            subtle: Color32::from_rgb(34, 37, 44),       // #22252C
            hover: Color32::from_rgb(44, 48, 58),        // #2C303A
            border_subtle: Color32::from_rgb(40, 43, 52),// #282B34
            border_strong: Color32::from_rgb(58, 63, 76),// #3A3F4C
            grid_line: Color32::from_rgb(33, 36, 44),
            text_primary: Color32::from_rgb(241, 243, 247),
            text_secondary: Color32::from_rgb(161, 168, 184),
            text_muted: Color32::from_rgb(113, 120, 136),
            blue: Color32::from_rgb(76, 141, 246),       // #4C8DF6
            green: Color32::from_rgb(52, 211, 153),      // #34D399
            amber: Color32::from_rgb(245, 184, 65),      // #F5B841
            rose: Color32::from_rgb(244, 114, 130),      // #F47282
            violet: Color32::from_rgb(167, 139, 250),    // #A78BFA
        }
    }

    const fn light() -> Self {
        Self {
            canvas: Color32::from_rgb(247, 247, 248),    // #F7F7F8 (Day Planner paper light)
            sidebar: Color32::from_rgb(241, 242, 245),   // #F1F2F5
            card: Color32::from_rgb(255, 255, 255),      // #FFFFFF
            subtle: Color32::from_rgb(244, 244, 246),    // #F4F4F6
            hover: Color32::from_rgb(232, 234, 239),     // #E8EAEF
            border_subtle: Color32::from_rgb(228, 228, 232), // #E4E4E8
            border_strong: Color32::from_rgb(206, 209, 218), // #CED1DA
            grid_line: Color32::from_rgb(234, 235, 239),
            text_primary: Color32::from_rgb(24, 24, 27), // #18181B
            text_secondary: Color32::from_rgb(82, 82, 91), // #52525B
            text_muted: Color32::from_rgb(113, 113, 122),// #71717A
            blue: Color32::from_rgb(37, 99, 235),        // #2563EB
            green: Color32::from_rgb(5, 150, 105),       // #059669
            amber: Color32::from_rgb(217, 119, 6),       // #D97706
            rose: Color32::from_rgb(225, 29, 72),        // #E11D48
            violet: Color32::from_rgb(124, 58, 237),     // #7C3AED
        }
    }

    fn lerp(a: &Self, b: &Self, t: f32) -> Self {
        Self {
            canvas: lerp_color(a.canvas, b.canvas, t),
            sidebar: lerp_color(a.sidebar, b.sidebar, t),
            card: lerp_color(a.card, b.card, t),
            subtle: lerp_color(a.subtle, b.subtle, t),
            hover: lerp_color(a.hover, b.hover, t),
            border_subtle: lerp_color(a.border_subtle, b.border_subtle, t),
            border_strong: lerp_color(a.border_strong, b.border_strong, t),
            grid_line: lerp_color(a.grid_line, b.grid_line, t),
            text_primary: lerp_color(a.text_primary, b.text_primary, t),
            text_secondary: lerp_color(a.text_secondary, b.text_secondary, t),
            text_muted: lerp_color(a.text_muted, b.text_muted, t),
            blue: lerp_color(a.blue, b.blue, t),
            green: lerp_color(a.green, b.green, t),
            amber: lerp_color(a.amber, b.amber, t),
            rose: lerp_color(a.rose, b.rose, t),
            violet: lerp_color(a.violet, b.violet, t),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FontPreset {
    ZhiSong,    // 默认：霞鹜新致宋 + 霞鹜文楷补全
    WenKai,     // 霞鹜文楷 + 霞鹜新致宋补全
    STFangsong, // 华文仿宋（读取本地系统字体）
    SystemSans, // 微软雅黑 / 系统无衬线
}

impl FontPreset {
    fn from_str(s: &str) -> Self {
        match s.to_ascii_lowercase().as_str() {
            "wenkai" => FontPreset::WenKai,
            "stfangsong" => FontPreset::STFangsong,
            "system" => FontPreset::SystemSans,
            "zhisong" => FontPreset::ZhiSong,
            _ => FontPreset::STFangsong,
        }
    }
    fn code(self) -> &'static str {
        match self {
            FontPreset::ZhiSong => "zhisong",
            FontPreset::WenKai => "wenkai",
            FontPreset::STFangsong => "stfangsong",
            FontPreset::SystemSans => "system",
        }
    }
    fn label(self, l: Lang) -> &'static str {
        match (l, self) {
            (Lang::Zh, FontPreset::ZhiSong) => "霞鹜新致宋",
            (Lang::Zh, FontPreset::WenKai) => "霞鹜文楷",
            (Lang::Zh, FontPreset::STFangsong) => "华文仿宋",
            (Lang::Zh, FontPreset::SystemSans) => "微软雅黑",
            (Lang::En, FontPreset::ZhiSong) => "LXGW ZhiSong",
            (Lang::En, FontPreset::WenKai) => "LXGW WenKai",
            (Lang::En, FontPreset::STFangsong) => "STFangsong",
            (Lang::En, FontPreset::SystemSans) => "System Sans",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NavTab {
    Home = 0,
    CustomFan = 1,
    Battery = 2,
    Diagnostics = 3,
    Settings = 4,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FanSubTab {
    Curves = 0,
    Profiles = 1,
    Tuning = 2,
}

const DIAG_ITEMS: &[(&str, &str, &str)] = &[
    ("EC Chip & Version", "EC 芯片与固件版本", "EC Chip & Firmware"),
    ("Temperature Sensors", "温度与风扇传感器", "Thermal & Fan Sensors"),
    ("Battery Information", "电池详细信息", "Battery Details"),
    ("EC Console Log", "EC 控制台日志", "EC Console Log"),
    ("Boot Timestamps", "启动耗时记录", "Boot Timestamps"),
    ("Coreboot Log", "Coreboot 引导日志", "Coreboot Log"),
    ("SPI Flash Info", "SPI 闪存信息", "SPI Flash Info"),
    ("EC Protocol Info", "EC 通信协议信息", "EC Protocol Info"),
    ("Power Delivery Log", "USB-PD 供电日志", "Power Delivery Log"),
];

const TAB_ANIM_SEC: f32 = 0.09;
const SUBTAB_ANIM_SEC: f32 = 0.08;

fn ease_out_cubic(t: f32) -> f32 {
    let c = t.clamp(0.0, 1.0);
    1.0 - (1.0 - c).powi(3)
}

fn lerp_color(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let mix = |x: u8, y: u8| -> u8 { (x as f32 + (y as f32 - x as f32) * t).round().clamp(0.0, 255.0) as u8 };
    Color32::from_rgba_unmultiplied(mix(a.r(), b.r()), mix(a.g(), b.g()), mix(a.b(), b.b()), mix(a.a(), b.a()))
}

struct PollOutcome {
    system_dark: bool,
    result: Result<crosec_fan::ipc::IpcResponse, String>,
}

struct BgPoller {
    latest: Arc<Mutex<Option<PollOutcome>>>,
    poll_now: Arc<AtomicBool>,
}

impl BgPoller {
    fn start(ctx: egui::Context, visible: Arc<AtomicBool>, stop: Arc<AtomicBool>) -> Self {
        let latest: Arc<Mutex<Option<PollOutcome>>> = Arc::new(Mutex::new(None));
        let poll_now = Arc::new(AtomicBool::new(true));
        let lat_c = latest.clone();
        let now_c = poll_now.clone();
        let vis_c = visible.clone();
        let stop_c = stop.clone();
        thread::spawn(move || {
            let mut last_run = Instant::now() - Duration::from_secs(10);
            while !stop_c.load(Ordering::Relaxed) {
                let forced = now_c.swap(false, Ordering::SeqCst);
                let is_vis = vis_c.load(Ordering::Relaxed);
                let interval_ms = if is_vis { 1500 } else { 5000 };
                if forced || last_run.elapsed() >= Duration::from_millis(interval_ms) {
                    last_run = Instant::now();
                    let system_dark = tray::platform::query_system_dark_mode();
                    let tok = read_token();
                    let result = ipc_call(IpcRequest::Snapshot { token: tok });
                    if let Ok(mut g) = lat_c.lock() {
                        *g = Some(PollOutcome { system_dark, result });
                    }
                    if is_vis || forced {
                        ctx.request_repaint();
                    }
                }
                for _ in 0..10 {
                    if stop_c.load(Ordering::Relaxed) || now_c.load(Ordering::Relaxed) {
                        break;
                    }
                    thread::sleep(Duration::from_millis(25));
                }
            }
        });
        Self { latest, poll_now }
    }

    fn trigger(&self) {
        self.poll_now.store(true, Ordering::SeqCst);
    }

    fn take(&self) -> Option<PollOutcome> {
        self.latest.try_lock().ok().and_then(|mut g| g.take())
    }
}

enum KbCommand {
    SetTarget {
        percent: u8,
        lock: bool,
        banner: String,
    },
    SetIdleSec {
        idle_sec: u32,
        banner: String,
    },
    SyncFromSnapshot {
        kb_target: Option<u8>,
        kblight_pct: Option<u8>,
        lock: bool,
        idle_sec: u32,
        dimmed: bool,
    },
    Hotkey(KbHotkey),
    Shutdown,
}

enum KbUiUpdate {
    TargetApplied {
        percent: u8,
        lock: bool,
        cfg: Option<Config>,
        banner: Option<String>,
        from_hotkey: bool,
    },
    IdleSecApplied {
        idle_sec: u32,
        cfg: Option<Config>,
        banner: Option<String>,
    },
    ErrorBanner(String),
}

struct KbController {
    stop: Arc<AtomicBool>,
    tx: Option<mpsc::Sender<KbCommand>>,
    ui_rx: mpsc::Receiver<KbUiUpdate>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Drop for KbController {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Send explicit Shutdown and drop sender FIRST so `cmd_rx.recv_timeout` wakes immediately,
        // then join the actor thread so exit-time brightness restore completes before `main()` exits.
        if let Some(tx) = self.tx.take() {
            let _ = tx.send(KbCommand::Shutdown);
            drop(tx);
        }
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

impl KbController {
    fn start(
        ctx: egui::Context,
        stop: Arc<AtomicBool>,
        poll_now: Arc<AtomicBool>,
        init_target: Option<u8>,
        init_lock: bool,
        init_idle_sec: u32,
    ) -> Self {
        let (cmd_tx, cmd_rx) = mpsc::channel::<KbCommand>();
        let (ui_tx, ui_rx) = mpsc::channel::<KbUiUpdate>();

        // 1) Session-1 overlapped HID hotkey listener on croskbhidremapper COL02
        let hk_tx = cmd_tx.clone();
        hid_kb::spawn_hotkey_listener(stop.clone(), move |hk| {
            let _ = hk_tx.send(KbCommand::Hotkey(hk));
        });

        // 2) Single-actor KB IPC, heartbeat & safe 250ms idle-dim controller thread (zero UI stall)
        let stop_actor = stop.clone();
        let handle = thread::spawn(move || {
            let mut hk_state = HotkeyBrightnessState::new(init_target.unwrap_or(50));
            let mut target_known = init_target.is_some();
            let mut lock_kb = init_lock;
            let mut idle_sec = init_idle_sec;
            let mut dimmed = false;
            let mut hw_partially_dimmed = false;
            let mut last_local_write = Instant::now() - Duration::from_secs(60);
            let mut last_heartbeat = Instant::now() - Duration::from_secs(60);
            let mut shutdown_requested = false;

            let process_cmd = |cmd: KbCommand,
                               hk_state: &mut HotkeyBrightnessState,
                               target_known: &mut bool,
                               lock_kb: &mut bool,
                               idle_sec: &mut u32,
                               dimmed: &mut bool,
                               hw_partially_dimmed: &mut bool,
                               last_local_write: &mut Instant,
                               last_heartbeat: &mut Instant|
             -> bool {
                match cmd {
                    KbCommand::Shutdown => return true,
                    KbCommand::SetTarget { percent, lock, banner } => {
                        let pct = percent.min(100);
                        hk_state.sync_target(pct);
                        *target_known = true;
                        *lock_kb = lock;
                        *last_local_write = Instant::now();
                        let tok = read_token();
                        match ipc_call(IpcRequest::SetKbLight { token: tok, percent: pct, lock }) {
                            Ok(r) if r.ok => {
                                *dimmed = false;
                                *hw_partially_dimmed = false;
                                let _ = ui_tx.send(KbUiUpdate::TargetApplied {
                                    percent: pct,
                                    lock,
                                    cfg: r.config,
                                    banner: Some(banner),
                                    from_hotkey: false,
                                });
                                poll_now.store(true, Ordering::SeqCst);
                            }
                            Ok(r) => {
                                let _ = ui_tx.send(KbUiUpdate::ErrorBanner(r.error));
                            }
                            Err(e) => {
                                let _ = ui_tx.send(KbUiUpdate::ErrorBanner(e));
                            }
                        }
                        ctx.request_repaint();
                    }
                    KbCommand::SetIdleSec { idle_sec: new_sec, banner } => {
                        *idle_sec = new_sec;
                        *last_local_write = Instant::now();
                        let tok = read_token();
                        match ipc_call(IpcRequest::SetKbIdleDim { token: tok, idle_sec: new_sec }) {
                            Ok(r) if r.ok => {
                                if new_sec == 0 {
                                    *dimmed = false;
                                    *hw_partially_dimmed = false;
                                }
                                let _ = ui_tx.send(KbUiUpdate::IdleSecApplied {
                                    idle_sec: new_sec,
                                    cfg: r.config,
                                    banner: Some(banner),
                                });
                                poll_now.store(true, Ordering::SeqCst);
                            }
                            Ok(r) => {
                                let _ = ui_tx.send(KbUiUpdate::ErrorBanner(r.error));
                            }
                            Err(e) => {
                                let _ = ui_tx.send(KbUiUpdate::ErrorBanner(e));
                            }
                        }
                        ctx.request_repaint();
                    }
                    KbCommand::SyncFromSnapshot {
                        kb_target,
                        kblight_pct,
                        lock,
                        idle_sec: snap_idle,
                        dimmed: snap_dimmed,
                    } => {
                        if last_local_write.elapsed() >= Duration::from_secs(3) {
                            *lock_kb = lock;
                            *idle_sec = snap_idle;
                            let was_dimmed = *dimmed;
                            apply_kb_snapshot_sync(
                                hk_state,
                                target_known,
                                dimmed,
                                kb_target,
                                kblight_pct,
                                snap_dimmed,
                            );
                            if !was_dimmed && *dimmed {
                                *last_heartbeat = Instant::now();
                            }
                        }
                    }
                    KbCommand::Hotkey(hk) => {
                        if !*target_known {
                            let tok = read_token();
                            if let Ok(r) = ipc_call(IpcRequest::Snapshot { token: tok }) {
                                if let Some(s) = r.snapshot {
                                    let safe_cur = s
                                        .kb_target
                                        .or_else(|| (!s.kb_idle_dimmed).then_some(s.kblight_pct).flatten());
                                    if let Some(cur) = safe_cur {
                                        hk_state.sync_target(cur);
                                        *target_known = true;
                                    }
                                }
                            }
                        }
                        let was_known = *target_known;
                        let old_pct = hk_state.target;
                        let new_pct = hk_state.apply(hk);
                        *target_known = true;
                        // Skip redundant IPC + config.toml write when clamped at 0% / 100% boundary while not dimmed
                        if !*dimmed && !*hw_partially_dimmed && was_known && new_pct == old_pct {
                            return false;
                        }
                        *last_local_write = Instant::now();
                        let tok = read_token();
                        match ipc_call(IpcRequest::SetKbLight {
                            token: tok,
                            percent: new_pct,
                            lock: *lock_kb,
                        }) {
                            Ok(r) if r.ok => {
                                *dimmed = false;
                                *hw_partially_dimmed = false;
                                let _ = ui_tx.send(KbUiUpdate::TargetApplied {
                                    percent: new_pct,
                                    lock: *lock_kb,
                                    cfg: r.config,
                                    banner: None,
                                    from_hotkey: true,
                                });
                                poll_now.store(true, Ordering::SeqCst);
                            }
                            Ok(r) => {
                                let _ = ui_tx.send(KbUiUpdate::ErrorBanner(r.error));
                            }
                            Err(e) => {
                                let _ = ui_tx.send(KbUiUpdate::ErrorBanner(e));
                            }
                        }
                        ctx.request_repaint();
                    }
                }
                false
            };

            while !stop_actor.load(Ordering::Relaxed) && !shutdown_requested {
                match cmd_rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(cmd) => {
                        if process_cmd(
                            cmd,
                            &mut hk_state,
                            &mut target_known,
                            &mut lock_kb,
                            &mut idle_sec,
                            &mut dimmed,
                            &mut hw_partially_dimmed,
                            &mut last_local_write,
                            &mut last_heartbeat,
                        ) {
                            break;
                        }
                        while let Ok(next_cmd) = cmd_rx.try_recv() {
                            if process_cmd(
                                next_cmd,
                                &mut hk_state,
                                &mut target_known,
                                &mut lock_kb,
                                &mut idle_sec,
                                &mut dimmed,
                                &mut hw_partially_dimmed,
                                &mut last_local_write,
                                &mut last_heartbeat,
                            ) {
                                shutdown_requested = true;
                                break;
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }

                if stop_actor.load(Ordering::Relaxed) || shutdown_requested || !target_known {
                    continue;
                }

                let target = hk_state.target;
                if (idle_sec == 0 || target == 0) && !dimmed && !hw_partially_dimmed {
                    // Strictly ZERO writes when disabled or target == 0
                    continue;
                }

                let idle_ms = hid_kb::query_user_idle_ms().unwrap_or(0);
                let laptop = hid_kb::is_laptop_mode();
                let action = match evaluate_idle_dim(idle_sec, target, idle_ms, laptop, dimmed) {
                    IdleDimAction::NoOp if hw_partially_dimmed => {
                        // Recover from a half-completed fade if user became active before final step succeeded
                        evaluate_idle_dim(idle_sec, target, idle_ms, laptop, true)
                    }
                    other => other,
                };
                match action {
                    IdleDimAction::NoOp => {
                        // Refresh daemon 30s liveness lease every ~10s while dimmed (zero EC/HID I/O)
                        if dimmed && last_heartbeat.elapsed() >= Duration::from_secs(10) {
                            let tok = read_token();
                            if let Ok(r) = ipc_call(IpcRequest::KbIdleHeartbeat { token: tok }) {
                                if r.ok {
                                    last_heartbeat = Instant::now();
                                }
                            }
                        }
                    }
                    IdleDimAction::ClearDimmedNoWrite => {
                        dimmed = false;
                        hw_partially_dimmed = false;
                    }
                    IdleDimAction::FadeToZero => {
                        let steps = compute_fade_steps(target, 0, 5);
                        let mut woke_mid_fade = false;
                        let mut aborted_by_external = false;
                        let mut final_ok = false;
                        for (idx, pct) in steps.iter().copied().enumerate() {
                            if stop_actor.load(Ordering::Relaxed) || shutdown_requested {
                                break;
                            }
                            if idx > 0 {
                                if hid_kb::is_laptop_mode()
                                    && hid_kb::query_user_idle_ms().unwrap_or(u64::MAX) < 500
                                {
                                    woke_mid_fade = true;
                                    break;
                                }
                                while let Ok(urgent) = cmd_rx.try_recv() {
                                    enum UrgentKind {
                                        Shutdown,
                                        Sync,
                                        ExternalWrite,
                                        IdleSec(u32),
                                    }
                                    let kind = match &urgent {
                                        KbCommand::Shutdown => UrgentKind::Shutdown,
                                        KbCommand::SyncFromSnapshot { .. } => UrgentKind::Sync,
                                        KbCommand::SetTarget { .. } | KbCommand::Hotkey(_) => {
                                            UrgentKind::ExternalWrite
                                        }
                                        KbCommand::SetIdleSec { idle_sec: s, .. } => {
                                            UrgentKind::IdleSec(*s)
                                        }
                                    };
                                    if process_cmd(
                                        urgent,
                                        &mut hk_state,
                                        &mut target_known,
                                        &mut lock_kb,
                                        &mut idle_sec,
                                        &mut dimmed,
                                        &mut hw_partially_dimmed,
                                        &mut last_local_write,
                                        &mut last_heartbeat,
                                    ) {
                                        shutdown_requested = true;
                                        break;
                                    }
                                    match kind {
                                        UrgentKind::Shutdown => {
                                            shutdown_requested = true;
                                            break;
                                        }
                                        UrgentKind::Sync => {}
                                        UrgentKind::ExternalWrite => {
                                            aborted_by_external = true;
                                            break;
                                        }
                                        UrgentKind::IdleSec(0) => {
                                            aborted_by_external = true;
                                            break;
                                        }
                                        UrgentKind::IdleSec(new_sec) => {
                                            let cur_idle = hid_kb::query_user_idle_ms().unwrap_or(0);
                                            let cur_lap = hid_kb::is_laptop_mode();
                                            let still_dim = !cur_lap
                                                || cur_idle >= (new_sec as u64).saturating_mul(1000);
                                            if !still_dim {
                                                woke_mid_fade = true;
                                                break;
                                            }
                                        }
                                    }
                                }
                                if shutdown_requested || aborted_by_external || woke_mid_fade {
                                    break;
                                }
                            }
                            let is_last = idx + 1 == steps.len();
                            let tok = read_token();
                            let ok = matches!(
                                ipc_call(IpcRequest::SetKbEphemeral {
                                    token: tok,
                                    percent: pct,
                                    dimmed: true,
                                    sync_driver: is_last,
                                }),
                                Ok(r) if r.ok
                            );
                            if ok {
                                hw_partially_dimmed = true;
                                if is_last {
                                    final_ok = true;
                                }
                            }
                            if !is_last {
                                thread::sleep(Duration::from_millis(50));
                            }
                        }

                        if shutdown_requested || stop_actor.load(Ordering::Relaxed) {
                            break;
                        } else if aborted_by_external {
                            // External SetTarget / Hotkey / SetIdleSec(0) already finalized state
                        } else if woke_mid_fade {
                            if hw_partially_dimmed && hk_state.target > 0 {
                                let tok = read_token();
                                let ok = matches!(
                                    ipc_call(IpcRequest::SetKbEphemeral {
                                        token: tok,
                                        percent: hk_state.target,
                                        dimmed: false,
                                        sync_driver: true,
                                    }),
                                    Ok(r) if r.ok
                                );
                                if ok {
                                    dimmed = false;
                                    hw_partially_dimmed = false;
                                    last_local_write = Instant::now();
                                } else {
                                    // Keep dimmed = true so next 250ms tick retries restoration
                                    dimmed = true;
                                    last_heartbeat = Instant::now();
                                }
                            }
                        } else if final_ok {
                            dimmed = true;
                            hw_partially_dimmed = false;
                            last_heartbeat = Instant::now();
                            last_local_write = Instant::now();
                        }
                        poll_now.store(true, Ordering::SeqCst);
                        ctx.request_repaint();
                    }
                    IdleDimAction::FadeToTarget(restore_pct) => {
                        let steps = compute_fade_steps(0, restore_pct, 5);
                        let mut aborted_by_external = false;
                        let mut final_ok = false;
                        for (idx, pct) in steps.iter().copied().enumerate() {
                            if stop_actor.load(Ordering::Relaxed) || shutdown_requested {
                                break;
                            }
                            if idx > 0 {
                                while let Ok(urgent) = cmd_rx.try_recv() {
                                    let aborts = matches!(
                                        urgent,
                                        KbCommand::Shutdown
                                            | KbCommand::SetTarget { .. }
                                            | KbCommand::Hotkey(_)
                                            | KbCommand::SetIdleSec { idle_sec: 0, .. }
                                    );
                                    if process_cmd(
                                        urgent,
                                        &mut hk_state,
                                        &mut target_known,
                                        &mut lock_kb,
                                        &mut idle_sec,
                                        &mut dimmed,
                                        &mut hw_partially_dimmed,
                                        &mut last_local_write,
                                        &mut last_heartbeat,
                                    ) {
                                        shutdown_requested = true;
                                        break;
                                    }
                                    if aborts {
                                        aborted_by_external = true;
                                        break;
                                    }
                                }
                                if shutdown_requested || aborted_by_external {
                                    break;
                                }
                            }
                            let is_last = idx + 1 == steps.len();
                            let tok = read_token();
                            let ok = matches!(
                                ipc_call(IpcRequest::SetKbEphemeral {
                                    token: tok,
                                    percent: pct,
                                    dimmed: !is_last,
                                    sync_driver: is_last,
                                }),
                                Ok(r) if r.ok
                            );
                            if is_last && ok {
                                final_ok = true;
                            }
                            if !is_last {
                                thread::sleep(Duration::from_millis(50));
                            }
                        }

                        if shutdown_requested || stop_actor.load(Ordering::Relaxed) {
                            break;
                        } else if !aborted_by_external && final_ok {
                            dimmed = false;
                            hw_partially_dimmed = false;
                            last_local_write = Instant::now();
                        }
                        poll_now.store(true, Ordering::SeqCst);
                        ctx.request_repaint();
                    }
                }
            }

            // Failsafe on GUI exit: never leave keyboard stuck dimmed after closing tray app
            if (dimmed || hw_partially_dimmed) && target_known && hk_state.target > 0 {
                let tok = read_token();
                let _ = ipc_call(IpcRequest::SetKbEphemeral {
                    token: tok,
                    percent: hk_state.target,
                    dimmed: false,
                    sync_driver: true,
                });
            }
        });

        Self {
            stop,
            tx: Some(cmd_tx),
            ui_rx,
            handle: Some(handle),
        }
    }

    fn send(&self, cmd: KbCommand) {
        if let Some(ref tx) = self.tx {
            let _ = tx.send(cmd);
        }
    }

    fn try_recv_ui(&self) -> Option<KbUiUpdate> {
        self.ui_rx.try_recv().ok()
    }
}

struct ChrultrabookApp {
    lang: Lang,
    theme_mode: ThemeMode,
    font_preset: FontPreset,
    loaded_font_names: Vec<String>,
    system_dark: bool,
    last_applied_dark: Option<bool>,
    last_theme_t: f32,
    last_viewport_size: Vec2,
    icons_applied: bool,
    poller: BgPoller,
    kb_ctrl: KbController,
    tab: NavTab,
    tab_anim_start: Instant,
    tab_slide_dir: f32,
    fan_subtab: FanSubTab,
    subtab_anim_start: Instant,
    logo_tex: egui::TextureHandle,
    tray: TrayController,
    snap: TelemetrySnapshot,
    cfg: Config,
    cfg_dirty: bool,
    status_banner: String,
    banner_anim_start: Instant,
    last_poll: Instant,
    temp_history: VecDeque<f32>,
    rpm_history: VecDeque<f32>,
    dragging_point: Option<usize>,
    new_profile_name: String,
    renaming_profile: Option<String>,
    rename_draft: String,
    rename_focus_once: bool,
    kb_slider: u8,
    kb_synced: bool,
    kb_slider_dragging: bool,
    kb_last_edit: Instant,
    sustain_lower: i32,
    sustain_upper: i32,
    batt_mode_idx: usize,
    charge_limit_ma: u32,
    batt_synced: bool,
    diag_idx: usize,
    diag_output: String,
    minimize_to_tray: bool,
    autostart_enabled: bool,
    ui_scale: f32,
    /// When the GUI window became unfocused/hidden (auto-exit timer for the idle timeout).
    gui_idle_since: Option<Instant>,
    /// Background "check for updates" state (GitHub Releases of FEI352/crosec-fan-rs).
    update_checking: bool,
    update_rx: Option<mpsc::Receiver<Option<(String, String)>>>,
    update_status: Option<String>,
    update_url: Option<String>,
}

impl ChrultrabookApp {
    fn new(cc: &eframe::CreationContext<'_>, start_minimized: bool) -> Self {
        let logo_img = egui::ColorImage::from_rgba_unmultiplied([128, 128], ICON_128_RGBA);
        let logo_tex = cc.egui_ctx.load_texture("app_logo", logo_img, egui::TextureOptions::LINEAR);

        let mut init_cfg = Config::default();
        let tok = read_token();
        if let Ok(resp) = ipc_call(IpcRequest::GetConfig { token: tok }) {
            if let Some(c) = resp.config {
                init_cfg = c;
            }
        } else if let Ok(c) = Config::load_or_create(&Config::default_path()) {
            init_cfg = c;
        }
        let lang = Lang::from_str(&init_cfg.language);
        let theme_mode = ThemeMode::from_str(&init_cfg.theme);
        let font_preset = FontPreset::from_str(&init_cfg.font);
        let loaded_font_names = apply_font_preset(&cc.egui_ctx, font_preset);
        cc.egui_ctx.set_pixels_per_point(init_cfg.ui_scale.clamp(0.8, 2.0));
        let system_dark = tray::platform::query_system_dark_mode();
        let init_dark = theme_mode.is_dark(system_dark);
        let pal = if init_dark { Palette::dark() } else { Palette::light() };
        apply_fluent_theme(&cc.egui_ctx, &pal, init_dark);

        memlog::set_enabled(init_cfg.mem_log_enabled);
        memlog::spawn("gui");
        let tray = TrayController::new(!start_minimized, lang == Lang::En);
        let pref_u8 = match theme_mode { ThemeMode::Light => 1, ThemeMode::Dark => 2, ThemeMode::System => 0 };
        tray.set_theme_pref(pref_u8);
        tray.set_active_mode(&init_cfg.mode);
        tray::platform::apply_win11_menu_theme(pref_u8);
        tray::platform::spawn_tray_thread(tray.clone(), Some(cc.egui_ctx.clone()));

        let init_theme_t = if init_dark { 1.0 } else { 0.0 };
        let poller = BgPoller::start(
            cc.egui_ctx.clone(),
            tray.window_visible.clone(),
            tray.want_quit.clone(),
        );
        let kb_ctrl = KbController::start(
            cc.egui_ctx.clone(),
            tray.want_quit.clone(),
            poller.poll_now.clone(),
            init_cfg.keyboard_backlight,
            init_cfg.keyboard_backlight_lock,
            init_cfg.keyboard_backlight_idle_sec,
        );
        let init_minimize_to_tray = init_cfg.minimize_to_tray;
        let init_ui_scale = init_cfg.ui_scale.clamp(0.8, 2.0);
        let init_kb_slider = init_cfg.keyboard_backlight.unwrap_or(50);
        let init_kb_synced = init_cfg.keyboard_backlight.is_some();
        let mut app = Self {
            lang,
            theme_mode,
            font_preset,
            loaded_font_names,
            system_dark,
            last_applied_dark: None,
            last_theme_t: init_theme_t,
            last_viewport_size: Vec2::ZERO,
            icons_applied: false,
            poller,
            kb_ctrl,
            tab: NavTab::Home,
            tab_anim_start: Instant::now(),
            tab_slide_dir: 1.0,
            fan_subtab: FanSubTab::Curves,
            subtab_anim_start: Instant::now(),
            logo_tex,
            tray,
            snap: TelemetrySnapshot::default(),
            cfg: init_cfg,
            cfg_dirty: false,
            status_banner: String::new(),
            banner_anim_start: Instant::now(),
            last_poll: Instant::now() - Duration::from_secs(10),
            temp_history: VecDeque::with_capacity(120),
            rpm_history: VecDeque::with_capacity(120),
            dragging_point: None,
            new_profile_name: String::new(),
            renaming_profile: None,
            rename_draft: String::new(),
            rename_focus_once: false,
            kb_slider: init_kb_slider,
            kb_synced: init_kb_synced,
            kb_slider_dragging: false,
            kb_last_edit: Instant::now() - Duration::from_secs(10),
            sustain_lower: 75,
            sustain_upper: 80,
            batt_mode_idx: 0,
            charge_limit_ma: 3000,
            batt_synced: false,
            diag_idx: 0,
            diag_output: String::new(),
            minimize_to_tray: init_minimize_to_tray,
            autostart_enabled: query_autostart_enabled(),
            ui_scale: init_ui_scale,
            gui_idle_since: None,
            update_checking: false,
            update_rx: None,
            update_status: None,
            update_url: None,
        };
        app.poll_snapshot();
        app
    }

    fn set_banner(&mut self, msg: impl Into<String>) {
        self.status_banner = msg.into();
        self.banner_anim_start = Instant::now();
    }

    fn set_lang(&mut self, next: Lang) {
        if self.lang != next {
            self.lang = next;
            self.cfg.language = next.code().to_string();
            self.tray.set_english(next == Lang::En);
            let msg = next.t("已切换界面语言为简体中文", "Switched language to English").to_string();
            self.save_config(&msg);
        }
    }

    fn set_theme(&mut self, next: ThemeMode) {
        if self.theme_mode != next {
            self.theme_mode = next;
            self.cfg.theme = next.code().to_string();
            let pref_u8 = match next { ThemeMode::Light => 1, ThemeMode::Dark => 2, ThemeMode::System => 0 };
            self.tray.set_theme_pref(pref_u8);
            tray::platform::apply_win11_menu_theme(pref_u8);
            let msg = match (self.lang, next) {
                (Lang::Zh, ThemeMode::System) => "外观主题已设为跟随系统",
                (Lang::Zh, ThemeMode::Light) => "已切换为浅色模式",
                (Lang::Zh, ThemeMode::Dark) => "已切换为深色模式",
                (Lang::En, ThemeMode::System) => "Theme set to follow system",
                (Lang::En, ThemeMode::Light) => "Switched to Light mode",
                (Lang::En, ThemeMode::Dark) => "Switched to Dark mode",
            };
            self.save_config(msg);
        }
    }

    fn set_font(&mut self, ctx: &egui::Context, next: FontPreset) {
        if self.font_preset != next {
            self.font_preset = next;
            self.cfg.font = next.code().to_string();
            self.loaded_font_names = apply_font_preset(ctx, next);
            let lbl = next.label(self.lang);
            let msg = match self.lang {
                Lang::Zh => format!("已切换界面字体为「{lbl}」"),
                Lang::En => format!("Font switched to {lbl}"),
            };
            self.save_config(&msg);
        }
    }

    fn switch_tab(&mut self, next: NavTab) {
        if self.tab != next {
            self.tab_slide_dir = if (next as i32) > (self.tab as i32) { 1.0 } else { -1.0 };
            self.tab = next;
            self.tab_anim_start = Instant::now();
        }
    }

    fn switch_subtab(&mut self, next: FanSubTab) {
        if self.fan_subtab != next {
            self.fan_subtab = next;
            self.subtab_anim_start = Instant::now();
        }
    }

    fn profile_display_name(&self, raw: &str) -> String {
        match (self.lang, raw) {
            (Lang::Zh, "Balanced") => "均衡".into(),
            (Lang::Zh, "Silent") => "静音".into(),
            (Lang::Zh, "Performance") => "性能".into(),
            _ => raw.to_string(),
        }
    }

    fn mode_display(&self, mode: &str) -> &'static str {
        match (self.lang, mode.to_ascii_lowercase().as_str()) {
            (Lang::Zh, "auto") => "自动温控",
            (Lang::Zh, "off") => "停转静音",
            (Lang::Zh, "max") => "全速运转",
            (Lang::Zh, "fixed") => "手动定速",
            (Lang::Zh, _) => "自定义曲线",
            (Lang::En, "auto") => "Auto",
            (Lang::En, "off") => "Off",
            (Lang::En, "max") => "Max",
            (Lang::En, "fixed") => "Fixed",
            (Lang::En, _) => "Custom",
        }
    }

    fn save_config(&mut self, msg: &str) {
        self.cfg.normalize();
        if let Some(p) = self.cfg.profiles.iter_mut().find(|p| p.name == self.cfg.active_profile) {
            p.curve = self.cfg.curve.clone();
        }
        let tok = read_token();
        match ipc_call(IpcRequest::SaveConfig { token: tok, config: self.cfg.clone() }) {
            Ok(resp) if resp.ok => {
                self.cfg_dirty = false;
                let dropped = resp
                    .config
                    .as_ref()
                    .is_some_and(|saved| {
                        saved.gui_idle_exit_enabled != self.cfg.gui_idle_exit_enabled
                            || saved.gui_idle_timeout_secs != self.cfg.gui_idle_timeout_secs
                            || saved.mem_log_enabled != self.cfg.mem_log_enabled
                            || (saved.ui_scale - self.cfg.ui_scale).abs() > 0.001
                            || saved.minimize_to_tray != self.cfg.minimize_to_tray
                    });
                if dropped {
                    self.set_banner(match self.lang {
                        Lang::Zh => "保存被旧版服务丢弃：请更新 crosec-fan.exe（服务）到同版本".to_string(),
                        Lang::En => "Saved config was stripped by an older service: update crosec-fan.exe to the same version".to_string(),
                    });
                } else {
                    self.set_banner(msg);
                }
                self.poll_snapshot();
            }
            Ok(resp) => self.set_banner(format!("{}: {}", self.lang.t("保存失败", "Save failed"), resp.error)),
            Err(e) => self.set_banner(format!("{}: {e}", self.lang.t("服务连接失败", "Service error"))),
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
                let lbl = self.mode_display(mode);
                self.set_banner(match self.lang {
                    Lang::Zh => format!("风扇模式已切换为「{lbl}」"),
                    Lang::En => format!("Fan mode set to {lbl}"),
                });
                self.poll_snapshot();
            }
            Ok(resp) => self.set_banner(format!("{}: {}", self.lang.t("切换失败", "Failed"), resp.error)),
            Err(e) => self.set_banner(format!("{}: {e}", self.lang.t("服务离线", "Service offline"))),
        }
    }

    fn poll_snapshot(&mut self) {
        self.last_poll = Instant::now();
        self.poller.trigger();
    }

    fn drain_kb_updates(&mut self) {
        while let Some(ev) = self.kb_ctrl.try_recv_ui() {
            match ev {
                KbUiUpdate::TargetApplied { percent, lock, cfg, banner, from_hotkey } => {
                    self.cfg.keyboard_backlight = Some(percent);
                    self.cfg.keyboard_backlight_lock = lock;
                    if !self.kb_slider_dragging {
                        self.kb_slider = percent;
                        self.kb_synced = true;
                    }
                    if let Some(c) = cfg {
                        if !self.cfg_dirty {
                            self.cfg = c;
                        }
                    }
                    if from_hotkey {
                        self.snap.kb_target = Some(percent);
                        self.snap.kblight_pct = Some(percent);
                        self.snap.kb_idle_dimmed = false;
                        self.kb_last_edit = Instant::now();
                    }
                    if let Some(b) = banner {
                        self.set_banner(b);
                    }
                }
                KbUiUpdate::IdleSecApplied { idle_sec, cfg, banner } => {
                    self.cfg.keyboard_backlight_idle_sec = idle_sec;
                    self.snap.kb_idle_sec = idle_sec;
                    if idle_sec == 0 {
                        self.snap.kb_idle_dimmed = false;
                    }
                    if let Some(c) = cfg {
                        if !self.cfg_dirty {
                            self.cfg = c;
                        }
                    }
                    if let Some(b) = banner {
                        self.set_banner(b);
                    }
                }
                KbUiUpdate::ErrorBanner(e) => {
                    self.set_banner(e);
                }
            }
        }
    }

    fn drain_bg_poll(&mut self) {
        let Some(outcome) = self.poller.take() else { return; };
        self.last_poll = Instant::now();
        self.system_dark = outcome.system_dark;
        match outcome.result {
            Ok(resp) if resp.ok => {
                if let Some(snap) = resp.snapshot {
                    let can_sync_kb = !self.kb_slider_dragging
                        && self.kb_last_edit.elapsed() >= Duration::from_secs(2);
                    if can_sync_kb {
                        if let Some(t) = snap.kb_target {
                            if self.kb_slider != t || !self.kb_synced {
                                self.kb_slider = t;
                                self.kb_synced = true;
                            }
                            self.cfg.keyboard_backlight = Some(t);
                        } else if !self.kb_synced && !snap.kb_idle_dimmed {
                            if let Some(kb) = snap.kblight_pct {
                                self.kb_slider = kb;
                                self.kb_synced = true;
                            }
                        }
                        if !self.cfg_dirty {
                            self.cfg.keyboard_backlight_lock = snap.kb_locked;
                            self.cfg.keyboard_backlight_idle_sec = snap.kb_idle_sec;
                        }
                        self.kb_ctrl.send(KbCommand::SyncFromSnapshot {
                            kb_target: snap.kb_target,
                            kblight_pct: (!snap.kb_idle_dimmed).then_some(snap.kblight_pct).flatten(),
                            lock: snap.kb_locked,
                            idle_sec: snap.kb_idle_sec,
                            dimmed: snap.kb_idle_dimmed,
                        });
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
                    if self.temp_history.len() >= 120 { self.temp_history.pop_front(); }
                    if self.rpm_history.len() >= 120 { self.rpm_history.pop_front(); }
                    self.temp_history.push_back(snap.target_temp_c);
                    self.rpm_history.push_back(rpm);
                    let duty_txt = snap.applied_duty.map(|d| format!("{d}%")).unwrap_or_else(|| self.lang.t("自动", "Auto").into());
                    self.tray.set_active_mode(&snap.mode);
                    self.tray.set_tooltip(&format!(
                        "Chrultrabook Tools · {:.0}°C · {:.0} RPM · {}",
                        snap.target_temp_c, rpm, duty_txt
                    ));
                    self.snap = snap;
                }
            }
            Ok(resp) => {
                self.snap.connected = false;
                self.set_banner(resp.error);
            }
            Err(e) => {
                self.snap.connected = false;
                if self.status_banner.is_empty() {
                    self.set_banner(format!("{}: {e}", self.lang.t("后台服务未连接", "Background service offline")));
                }
            }
        }
    }

    fn render_sidebar(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let l = self.lang;
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.add(egui::Image::new(&self.logo_tex).fit_to_exact_size(Vec2::splat(30.0)).corner_radius(CornerRadius::same(7)));
            ui.add_space(6.0);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing.y = 1.0;
                ui.label(RichText::new("Chrultrabook").size(14.5).strong().color(p.text_primary));
                ui.label(RichText::new(l.t("硬件控制中心", "Control Center")).size(11.0).color(p.text_muted));
            });
        });
        ui.add_space(14.0);

        let nav_items = [
            (NavTab::Home, l.t("主页概览", "Home")),
            (NavTab::CustomFan, l.t("风扇曲线", "Fan Curves")),
            (NavTab::Battery, l.t("电池管理", "Battery")),
            (NavTab::Diagnostics, l.t("硬件诊断", "Diagnostics")),
            (NavTab::Settings, l.t("偏好设置", "Settings")),
        ];

        let item_h = 36.0_f32;
        let gap = 4.0_f32;
        let stride = item_h + gap;
        let start_pos = ui.cursor().min;
        let nav_w = ui.available_width();

        let target_idx = self.tab as usize as f32;
        let anim_idx = ui.ctx().animate_value_with_time(egui::Id::new("sidebar_active_pill"), target_idx, 0.13);
        let pill_rect = Rect::from_min_size(
            Pos2::new(start_pos.x, start_pos.y + anim_idx * stride),
            Vec2::new(nav_w, item_h),
        );
        ui.painter().rect_filled(pill_rect, CornerRadius::same(8), p.card);
        ui.painter().rect_stroke(pill_rect, CornerRadius::same(8), Stroke::new(1.0_f32, p.border_strong), egui::StrokeKind::Inside);
        let bar_rect = Rect::from_min_size(
            Pos2::new(pill_rect.left() + 3.0, pill_rect.top() + 9.0),
            Vec2::new(3.0, item_h - 18.0),
        );
        ui.painter().rect_filled(bar_rect, CornerRadius::same(2), p.blue);

        let mut next_tab = None;
        for (i, (t, label)) in nav_items.iter().enumerate() {
            let rect = Rect::from_min_size(
                Pos2::new(start_pos.x, start_pos.y + i as f32 * stride),
                Vec2::new(nav_w, item_h),
            );
            let resp = ui.allocate_rect(rect, Sense::click());
            let active = self.tab == *t;
            let hover_t = ui.ctx().animate_bool_with_time(egui::Id::new(("nav_hover", i)), resp.hovered() && !active, 0.08);
            if hover_t > 0.01 {
                let hc = lerp_color(Color32::TRANSPARENT, p.hover, hover_t * 0.7);
                ui.painter().rect_filled(rect, CornerRadius::same(8), hc);
            }
            let text_col = if active || resp.hovered() { p.text_primary } else { p.text_secondary };
            ui.painter().text(
                Pos2::new(rect.left() + 16.0, rect.center().y),
                egui::Align2::LEFT_CENTER,
                *label,
                egui::FontId::proportional(13.5),
                text_col,
            );
            if resp.clicked() {
                next_tab = Some(*t);
            }
        }
        if let Some(nt) = next_tab {
            self.switch_tab(nt);
        }

        // Clean minimalist sidebar footer: hardware chip + service status only (Theme & Language live in Settings)
        let footer_h = 56.0_f32;
        let spare = (ui.available_height() - footer_h).max(16.0);
        ui.add_space(spare);

        if !self.snap.chip.name.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(6.0);
                ui.label(RichText::new(format!("EC · {}", self.snap.chip.name)).size(11.0).color(p.text_muted));
            });
            ui.add_space(2.0);
        }
        let (dot_col, status_txt) = if self.snap.connected {
            (p.green, l.t("后台服务运行中", "Service Online"))
        } else {
            (p.rose, l.t("后台服务未连接", "Service Offline"))
        };
        ui.horizontal(|ui| {
            ui.add_space(6.0);
            ui.label(RichText::new("●").color(dot_col).size(10.0));
            ui.label(RichText::new(status_txt).size(11.5).color(p.text_muted));
        });
    }

    fn render_home(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let l = self.lang;
        ui.horizontal(|ui| {
            ui.label(RichText::new(l.t("硬件仪表盘", "Dashboard")).size(21.0).strong().color(p.text_primary));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if subtle_button(ui, p, l.t("刷新", "Refresh")).clicked() {
                    self.poll_snapshot();
                }
            });
        });
        ui.add_space(10.0);

        // Row 1: 4 Crisp Dashboard KPI Cards
        ui.columns(4, |cols| {
            let mode_str = if self.snap.mode == "curve" {
                self.profile_display_name(&self.snap.active_profile)
            } else {
                self.mode_display(&self.snap.mode).to_string()
            };
            metric_card(&mut cols[0], p, l.t("当前模式", "Active Mode"), &mode_str, p.blue);

            let temp_col = if self.snap.target_temp_c >= 75.0 { p.rose }
                else if self.snap.target_temp_c >= 58.0 { p.amber }
                else { p.green };
            metric_card(&mut cols[1], p, l.t("核心温度", "Core Temp"), &format!("{:.0} °C", self.snap.target_temp_c), temp_col);

            let fan_txt = if self.snap.fans.is_empty() {
                "—".into()
            } else if self.snap.fans.len() == 1 {
                format!("{} RPM", self.snap.fans[0].rpm.unwrap_or(0))
            } else {
                format!("{} / {}", self.snap.fans[0].rpm.unwrap_or(0), self.snap.fans[1].rpm.unwrap_or(0))
            };
            metric_card(&mut cols[2], p, l.t("双风扇转速", "Fan Speed"), &fan_txt, p.text_primary);

            let duty_txt = match self.snap.applied_duty {
                Some(d) => format!("{d} %"),
                None => l.t("自动", "Auto").to_string(),
            };
            metric_card(&mut cols[3], p, l.t("目标占空比", "Target Duty"), &duty_txt, p.violet);
        });

        ui.add_space(10.0);

        // Row 2: HERO CENTERPIECE — Interactive Live Fan Curve + Mode & Profile Controls right on Dashboard!
        full_card(ui, p, |ui| {
            let mut picked_mode: Option<&str> = None;
            let mut picked_prof: Option<String> = None;
            let mut do_save_apply = false;
            let mut goto_curves = false;

            ui.horizontal(|ui| {
                ui.label(RichText::new(l.t("实时风扇曲线", "Live Fan Curve")).size(14.5).strong().color(p.text_primary));
                ui.add_space(8.0);
                // Inline 4-mode segmented pill tray
                pill_tray(ui, p, |ui| {
                    for (m, lbl) in [
                        ("auto", l.t("自动", "Auto")),
                        ("off", l.t("停转", "Off")),
                        ("max", l.t("全速", "Max")),
                        ("curve", l.t("曲线", "Custom")),
                    ] {
                        let sel = self.cfg.mode.eq_ignore_ascii_case(m);
                        if segmented_pill(ui, p, lbl, sel, 56.0).clicked() {
                            picked_mode = Some(m);
                        }
                    }
                });
                ui.add_space(6.0);
                let cur_prof = self.cfg.active_profile.clone();
                let cur_disp = self.profile_display_name(&cur_prof);
                egui::ComboBox::from_id_salt("dash_profile_combo")
                    .selected_text(&cur_disp)
                    .width(104.0)
                    .show_ui(ui, |ui| {
                        for pr in &self.cfg.profiles {
                            let disp = self.profile_display_name(&pr.name);
                            if ui.selectable_label(pr.name == cur_prof, &disp).clicked() {
                                picked_prof = Some(pr.name.clone());
                            }
                        }
                    });

                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if self.cfg_dirty {
                        if primary_button(ui, p, l.t("保存生效", "Save & Apply")).clicked() {
                            do_save_apply = true;
                        }
                    }
                    if subtle_button(ui, p, l.t("高级编辑", "Details")).clicked() {
                        goto_curves = true;
                    }
                });
            });

            if let Some(m) = picked_mode { self.set_mode(m, None, None); }
            if let Some(pr) = picked_prof { self.set_mode("curve", None, Some(pr)); }
            if do_save_apply {
                self.cfg.mode = "curve".into();
                let msg = l.t("风扇曲线已保存并生效", "Fan curve saved and applied").to_string();
                self.save_config(&msg);
            }
            if goto_curves { self.switch_tab(NavTab::CustomFan); }

            ui.add_space(6.0);
            self.draw_interactive_curve_canvas(ui, p, 178.0);
        });

        ui.add_space(10.0);

        // Row 3: Two Balanced Dashboard Modules (Left: Thermal Sensors + Sparklines | Right: Quick Controls & Battery)
        ui.columns(2, |cols| {
            // Left: All 4 EC Thermal Sensors (2x2 clean grid) + live SOC & Fan sparklines
            full_card(&mut cols[0], p, |ui| {
                ui.label(RichText::new(l.t("传感器与实时走势", "Sensors & Trends")).size(13.5).strong().color(p.text_primary));
                ui.add_space(8.0);
                let sensors = self.snap.sensors.clone();
                if !sensors.is_empty() {
                    let cols_n = sensors.len().min(4).max(1);
                    ui.columns(cols_n, |scols| {
                        for (i, s) in sensors.iter().take(4).enumerate() {
                            egui::Frame::new()
                                .fill(p.subtle)
                                .stroke(Stroke::new(1.0_f32, p.border_subtle))
                                .corner_radius(CornerRadius::same(7))
                                .inner_margin(egui::Margin::symmetric(8, 6))
                                .show(&mut scols[i], |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(RichText::new(&s.name).size(10.5).color(p.text_muted));
                                    ui.label(RichText::new(format!("{}°C", s.temp_c)).size(14.5).strong().color(p.text_primary));
                                });
                        }
                    });
                    ui.add_space(8.0);
                }
                ui.columns(2, |gcols| {
                    draw_sparkline_h(&mut gcols[0], p, &self.temp_history, 25.0, 95.0, p.amber, "°C", 82.0);
                    draw_sparkline_h(&mut gcols[1], p, &self.rpm_history, 0.0, 6500.0, p.blue, "RPM", 82.0);
                });
            });

            // Right: Quick Hardware Controls (Keyboard Brightness + Auto-dim + Manual Fixed Duty + Battery Glance)
            full_card(&mut cols[1], p, |ui| {
                ui.spacing_mut().item_spacing.y = 5.0;
                ui.label(RichText::new(l.t("快捷硬件控制", "Quick Controls")).size(13.5).strong().color(p.text_primary));
                ui.add_space(2.0);

                // Keyboard brightness + persistent anti-reset Lock toggle (100% async non-blocking IPC)
                ui.horizontal(|ui| {
                    ui.label(RichText::new(l.t("键盘背光", "Keyboard Light")).size(12.5).color(p.text_secondary));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let pct_col = if self.snap.kb_idle_dimmed { p.text_muted } else { p.blue };
                        ui.label(RichText::new(format!("{}%", self.kb_slider)).size(12.5).strong().color(pct_col));
                        ui.add_space(6.0);
                        let mut lock_kb = self.cfg.keyboard_backlight_lock;
                        let lock_lbl = RichText::new(l.t("锁定", "Lock")).size(11.0).color(if lock_kb { p.green } else { p.text_muted });
                        if ui.checkbox(&mut lock_kb, lock_lbl).changed() {
                            self.cfg.keyboard_backlight_lock = lock_kb;
                            self.kb_last_edit = Instant::now();
                            let banner = if lock_kb {
                                match l {
                                    Lang::Zh => format!("键盘背光已锁定在 {}%（防唤醒重亮）", self.kb_slider),
                                    Lang::En => format!("Keyboard light locked at {}%", self.kb_slider),
                                }
                            } else {
                                l.t("已解除键盘背光锁定", "Keyboard light lock disabled").to_string()
                            };
                            self.kb_ctrl.send(KbCommand::SetTarget {
                                percent: self.kb_slider,
                                lock: lock_kb,
                                banner,
                            });
                        }
                    });
                });
                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 68.0).max(100.0);
                    ui.spacing_mut().slider_width = w;
                    let sl = ui.add(egui::Slider::new(&mut self.kb_slider, 0..=100).step_by(10.0).show_value(false));
                    self.kb_slider_dragging = sl.dragged();
                    if sl.drag_stopped() || (sl.changed() && !sl.dragged()) || compact_subtle_button(ui, p, l.t("应用", "Set")).clicked() {
                        let lock_kb = self.cfg.keyboard_backlight_lock;
                        self.kb_last_edit = Instant::now();
                        let banner = match l {
                            Lang::Zh => format!("键盘背光已设至 {}%{}", self.kb_slider, if lock_kb { "（已持久锁定）" } else { "" }),
                            Lang::En => format!("Keyboard brightness set to {}%{}", self.kb_slider, if lock_kb { " (locked)" } else { "" }),
                        };
                        self.kb_ctrl.send(KbCommand::SetTarget {
                            percent: self.kb_slider,
                            lock: lock_kb,
                            banner,
                        });
                    }
                });

                // Sleek compact Auto-dim pill selector (Off / 15s / 30s / 60s) — async non-blocking IPC
                let mut picked_idle: Option<u32> = None;
                ui.horizontal(|ui| {
                    ui.label(RichText::new(l.t("空闲熄灯", "Auto-dim")).size(12.0).color(p.text_muted));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        compact_pill_tray(ui, p, |ui| {
                            for (sec, lbl, w) in [
                                (0u32, l.t("关", "Off"), 32.0),
                                (15u32, "15s", 34.0),
                                (30u32, "30s", 34.0),
                                (60u32, "60s", 34.0),
                            ] {
                                let active = self.cfg.keyboard_backlight_idle_sec == sec;
                                if compact_pill(ui, p, ("kb_idle_pill", sec), lbl, active, w).clicked() && !active {
                                    picked_idle = Some(sec);
                                }
                            }
                        });
                    });
                });
                if let Some(sec) = picked_idle {
                    self.cfg.keyboard_backlight_idle_sec = sec;
                    self.kb_last_edit = Instant::now();
                    let banner = if sec == 0 {
                        l.t("已关闭键盘背光空闲自动熄灯", "Keyboard auto-dim disabled").to_string()
                    } else {
                        match l {
                            Lang::Zh => format!("键盘背光空闲自动熄灯已设为 {sec} 秒"),
                            Lang::En => format!("Keyboard auto-dim set to {sec}s"),
                        }
                    };
                    self.kb_ctrl.send(KbCommand::SetIdleSec { idle_sec: sec, banner });
                }

                ui.add_space(3.0);
                // Manual fixed duty
                ui.horizontal(|ui| {
                    ui.label(RichText::new(l.t("手动定速", "Manual Duty")).size(12.5).color(p.text_secondary));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(RichText::new(format!("{}%", self.cfg.fixed_duty)).size(12.5).strong().color(p.violet));
                    });
                });
                ui.horizontal(|ui| {
                    let w = (ui.available_width() - 68.0).max(100.0);
                    ui.spacing_mut().slider_width = w;
                    let mut fixed = self.cfg.fixed_duty;
                    let sl = ui.add(egui::Slider::new(&mut fixed, 0..=100).show_value(false));
                    if sl.changed() { self.cfg.fixed_duty = fixed; }
                    if sl.drag_stopped() || compact_subtle_button(ui, p, l.t("定速", "Fix")).clicked() {
                        self.set_mode("fixed", Some(self.cfg.fixed_duty), None);
                    }
                });

                ui.add_space(4.0);
                // Battery & USB-C PROCHOT glance bar
                if let Some(ref b) = self.snap.battery {
                    let pwr = &self.snap.charger_power;
                    let prochot_bad = pwr.prochot_asserted == Some(true)
                        || (pwr.supported && pwr.ac && pwr.input_current_ma > 0 && (pwr.input_current_ma as u32) < self.cfg.prochot_min_input_ma);
                    let b_txt = if prochot_bad {
                        match l {
                            Lang::Zh => format!("PROCHOT 限流告警 · 输入 {}mA · 电池 {:.0}%", pwr.input_current_ma, b.charge_pct),
                            Lang::En => format!("PROCHOT Throttle · Input {}mA · Batt {:.0}%", pwr.input_current_ma, b.charge_pct),
                        }
                    } else if pwr.supported && pwr.ac {
                        match l {
                            Lang::Zh => format!("电池 {:.0}% · AC {}mA · {:+.1}W", b.charge_pct, pwr.input_current_ma, b.power_w),
                            Lang::En => format!("Battery {:.0}% · AC {}mA · {:+.1}W", b.charge_pct, pwr.input_current_ma, b.power_w),
                        }
                    } else {
                        match l {
                            Lang::Zh => format!("电池 {:.0}% · 健康 {:.0}% · {:+.1}W", b.charge_pct, b.health_pct, b.power_w),
                            Lang::En => format!("Battery {:.0}% · Health {:.0}% · {:+.1}W", b.charge_pct, b.health_pct, b.power_w),
                        }
                    };
                    let dot_col = if prochot_bad { p.rose } else if b.charging { p.green } else { p.amber };
                    egui::Frame::new()
                        .fill(p.subtle)
                        .stroke(Stroke::new(1.0_f32, if prochot_bad { p.rose } else { p.border_subtle }))
                        .corner_radius(CornerRadius::same(7))
                        .inner_margin(egui::Margin::symmetric(10, 5))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                ui.label(RichText::new("●").color(dot_col).size(9.0));
                                ui.label(RichText::new(b_txt).size(11.5).color(if prochot_bad { p.rose } else { p.text_secondary }));
                            });
                        });
                }
            });
        });
    }

    fn render_custom_fan(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let l = self.lang;
        let mut next_sub = None;
        ui.horizontal(|ui| {
            ui.label(RichText::new(l.t("风扇曲线", "Fan Curves")).size(21.0).strong().color(p.text_primary));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.allocate_ui(Vec2::new(228.0, 32.0), |ui| {
                    egui::Frame::new()
                        .fill(p.card)
                        .stroke(Stroke::new(1.0_f32, p.border_subtle))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::same(3))
                        .show(ui, |ui| {
                            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                                ui.spacing_mut().item_spacing.x = 3.0;
                                for (sub, lbl) in [
                                    (FanSubTab::Curves, l.t("曲线编辑", "Curve")),
                                    (FanSubTab::Profiles, l.t("预设方案", "Profiles")),
                                    (FanSubTab::Tuning, l.t("高级参数", "Tuning")),
                                ] {
                                    if segmented_pill(ui, p, lbl, self.fan_subtab == sub, 72.0).clicked() {
                                        next_sub = Some(sub);
                                    }
                                }
                            });
                        });
                });
            });
        });
        if let Some(ns) = next_sub {
            self.switch_subtab(ns);
        }
        ui.add_space(12.0);

        let sub_t = (self.subtab_anim_start.elapsed().as_secs_f32() / SUBTAB_ANIM_SEC).clamp(0.0, 1.0);
        let sub_ease = ease_out_cubic(sub_t);
        if sub_t < 1.0 {
            ui.ctx().request_repaint();
        }

        ui.scope(|ui| {
            if sub_t < 1.0 {
                ui.multiply_opacity(0.65 + 0.35 * sub_ease);
            }
            match self.fan_subtab {
                FanSubTab::Curves => self.render_fan_curves_subtab(ui, p),
                FanSubTab::Profiles => self.render_fan_profiles_subtab(ui, p),
                FanSubTab::Tuning => self.render_fan_tuning_subtab(ui, p),
            }
        });
    }

    fn render_fan_curves_subtab(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let l = self.lang;
        full_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(l.t("当前方案", "Profile")).color(p.text_secondary));
                let cur = self.cfg.active_profile.clone();
                let cur_disp = self.profile_display_name(&cur);
                let mut switch_to = None;
                egui::ComboBox::from_id_salt("curve_prof_sel")
                    .selected_text(&cur_disp)
                    .width(120.0)
                    .show_ui(ui, |ui| {
                        for pr in &self.cfg.profiles {
                            let disp = self.profile_display_name(&pr.name);
                            if ui.selectable_label(pr.name == cur, &disp).clicked() {
                                switch_to = Some(pr.name.clone());
                            }
                        }
                    });
                if let Some(name) = switch_to {
                    self.cfg.select_profile(&name);
                    self.cfg_dirty = true;
                }
                ui.add_space(6.0);
                if subtle_button(ui, p, l.t("＋ 添加节点", "+ Add Point")).clicked() {
                    let next_t = self.cfg.curve.last().map(|pt| (pt.temp_c + 5.0).min(95.0)).unwrap_or(50.0);
                    let next_d = self.cfg.interpolate_duty(next_t);
                    self.cfg.curve.push(CurvePoint { temp_c: next_t, duty: next_d });
                    self.cfg.curve.sort_by(|a, b| a.temp_c.total_cmp(&b.temp_c));
                    self.cfg_dirty = true;
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if primary_button(ui, p, l.t("保存并启用", "Save & Apply")).clicked() {
                        self.cfg.mode = "curve".into();
                        let msg = l.t("风扇曲线已保存并生效", "Fan curve saved and applied").to_string();
                        self.save_config(&msg);
                    }
                    if subtle_button(ui, p, l.t("仅保存", "Save")).clicked() {
                        let msg = l.t("风扇曲线已保存", "Fan curve saved").to_string();
                        self.save_config(&msg);
                    }
                });
            });
            ui.add_space(8.0);
            ui.label(RichText::new(l.t("拖动控制点即可调整温度与转速，红点为当前实时状态", "Drag points to adjust curve; red dot shows current operating point")).size(12.0).color(p.text_muted));
            ui.add_space(8.0);
            self.draw_interactive_curve_canvas(ui, p, 240.0);
        });

        ui.add_space(12.0);
        full_card(ui, p, |ui| {
            ui.label(RichText::new(l.t("节点数值微调", "Curve Points")).size(14.0).strong().color(p.text_primary));
            ui.add_space(8.0);
            let mut remove_idx: Option<usize> = None;
            let len = self.cfg.curve.len();
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(10.0, 8.0);
                for (i, pt) in self.cfg.curve.iter_mut().enumerate() {
                    egui::Frame::new()
                        .fill(p.subtle)
                        .stroke(Stroke::new(1.0_f32, p.border_subtle))
                        .corner_radius(CornerRadius::same(8))
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.label(RichText::new(format!("#{}", i + 1)).size(11.5).color(p.text_muted));
                                if ui.add(egui::DragValue::new(&mut pt.temp_c).range(25.0..=95.0).speed(0.5).suffix("°C")).changed() { self.cfg_dirty = true; }
                                if ui.add(egui::DragValue::new(&mut pt.duty).range(0..=100).speed(1).suffix("%")).changed() { self.cfg_dirty = true; }
                                if len > 2 && ui.add(egui::Button::new(RichText::new("×").color(p.text_muted)).frame(false)).clicked() {
                                    remove_idx = Some(i);
                                }
                            });
                        });
                }
            });
            if let Some(idx) = remove_idx {
                self.cfg.curve.remove(idx);
                self.cfg_dirty = true;
            }
        });
    }

    fn render_fan_profiles_subtab(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let l = self.lang;
        full_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(l.t("已保存的温控方案", "Saved Profiles")).size(14.0).strong().color(p.text_primary));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    ui.label(RichText::new(l.t("双击方案名或点击重命名即可改名", "Double-click name or click Rename to edit")).size(11.5).color(p.text_muted));
                });
            });
            ui.add_space(10.0);
            let mut action: Option<(&str, String)> = None;
            let mut commit_rename: Option<(String, String)> = None;
            let mut cancel_rename = false;
            let profiles_snapshot = self.cfg.profiles.clone();
            for prof in &profiles_snapshot {
                let is_active = prof.name == self.cfg.active_profile;
                let is_editing = self.renaming_profile.as_deref() == Some(prof.name.as_str());
                let disp = self.profile_display_name(&prof.name);
                egui::Frame::new()
                    .fill(p.subtle)
                    .stroke(Stroke::new(1.0_f32, if is_active { p.blue } else { p.border_subtle }))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(egui::Margin::symmetric(14, 10))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            if is_editing {
                                let te = ui.add(
                                    egui::TextEdit::singleline(&mut self.rename_draft)
                                        .desired_width(180.0)
                                        .id_salt(("rename_prof_input", &prof.name)),
                                );
                                if self.rename_focus_once {
                                    te.request_focus();
                                    self.rename_focus_once = false;
                                }
                                let enter = te.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                                let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
                                if enter {
                                    commit_rename = Some((prof.name.clone(), self.rename_draft.trim().to_string()));
                                } else if esc {
                                    cancel_rename = true;
                                }
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if subtle_button(ui, p, l.t("取消", "Cancel")).clicked() {
                                        cancel_rename = true;
                                    }
                                    if primary_button(ui, p, l.t("保存", "Save")).clicked() {
                                        commit_rename = Some((prof.name.clone(), self.rename_draft.trim().to_string()));
                                    }
                                });
                            } else {
                                let name_resp = ui.add(
                                    egui::Label::new(RichText::new(&disp).size(14.0).strong().color(p.text_primary))
                                        .sense(Sense::click()),
                                );
                                if name_resp.double_clicked() {
                                    action = Some(("start_rename", prof.name.clone()));
                                }
                                ui.label(RichText::new(match l {
                                    Lang::Zh => format!("{} 个节点", prof.curve.len()),
                                    Lang::En => format!("{} points", prof.curve.len()),
                                }).size(12.0).color(p.text_muted));
                                if is_active {
                                    ui.label(RichText::new(l.t("· 当前生效", "· Active")).size(12.0).color(p.blue));
                                }
                                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                    if profiles_snapshot.len() > 1 && subtle_button(ui, p, l.t("删除", "Delete")).clicked() {
                                        action = Some(("delete", prof.name.clone()));
                                    }
                                    if subtle_button(ui, p, l.t("重命名", "Rename")).clicked() {
                                        action = Some(("start_rename", prof.name.clone()));
                                    }
                                    if !is_active {
                                        if primary_button(ui, p, l.t("启用", "Apply")).clicked() {
                                            action = Some(("apply", prof.name.clone()));
                                        }
                                    }
                                });
                            }
                        });
                    });
                ui.add_space(6.0);
            }
            if cancel_rename {
                self.renaming_profile = None;
                self.rename_draft.clear();
            }
            if let Some((old_name, new_name)) = commit_rename {
                self.renaming_profile = None;
                self.rename_draft.clear();
                if new_name.is_empty() {
                    self.set_banner(l.t("方案名称不能为空", "Profile name cannot be empty"));
                } else if new_name == old_name {
                    // no-op
                } else if self.cfg.profiles.iter().any(|pr| pr.name.eq_ignore_ascii_case(&new_name)) {
                    self.set_banner(l.t("已存在同名方案", "A profile with that name already exists"));
                } else {
                    if let Some(pr) = self.cfg.profiles.iter_mut().find(|pr| pr.name == old_name) {
                        pr.name = new_name.clone();
                    }
                    if self.cfg.active_profile == old_name {
                        self.cfg.active_profile = new_name.clone();
                    }
                    let msg = match l {
                        Lang::Zh => format!("已将方案「{old_name}」重命名为「{new_name}」"),
                        Lang::En => format!("Renamed profile '{old_name}' to '{new_name}'"),
                    };
                    self.save_config(&msg);
                }
            }
            if let Some((act, name)) = action {
                match act {
                    "start_rename" => {
                        self.renaming_profile = Some(name.clone());
                        self.rename_draft = name;
                        self.rename_focus_once = true;
                    }
                    "apply" => self.set_mode("curve", None, Some(name)),
                    "delete" => {
                        if self.renaming_profile.as_deref() == Some(name.as_str()) {
                            self.renaming_profile = None;
                        }
                        self.cfg.profiles.retain(|pr| pr.name != name);
                        if self.cfg.active_profile == name {
                            let first = self.cfg.profiles[0].name.clone();
                            self.cfg.select_profile(&first);
                        }
                        let msg = match l {
                            Lang::Zh => format!("已删除方案「{name}」"),
                            Lang::En => format!("Deleted profile {name}"),
                        };
                        self.save_config(&msg);
                    }
                    _ => {}
                }
            }

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(l.t("基于当前曲线新建方案", "Save current curve as")).color(p.text_secondary));
                ui.add(egui::TextEdit::singleline(&mut self.new_profile_name).desired_width(180.0).hint_text(l.t("输入方案名称", "Profile name")));
                if primary_button(ui, p, l.t("创建", "Create")).clicked() {
                    let n = self.new_profile_name.trim().to_string();
                    if !n.is_empty() && !self.cfg.profiles.iter().any(|pr| pr.name == n) {
                        self.cfg.profiles.push(FanProfile { name: n.clone(), curve: self.cfg.curve.clone() });
                        self.cfg.active_profile = n.clone();
                        self.new_profile_name.clear();
                        let msg = match l {
                            Lang::Zh => format!("已创建方案「{n}」"),
                            Lang::En => format!("Created profile {n}"),
                        };
                        self.save_config(&msg);
                    }
                }
            });
        });
    }

    fn render_fan_tuning_subtab(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let l = self.lang;
        full_card(ui, p, |ui| {
            ui.label(RichText::new(l.t("温控传感器与平滑策略", "Thermal Sensors & Smoothing")).size(14.0).strong().color(p.text_primary));
            ui.add_space(8.0);
            ui.label(RichText::new(l.t("勾选参与温控计算的传感器（全不选则自动取最高温）", "Select sensors to track (empty uses highest valid sensor)")).size(12.0).color(p.text_muted));
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                let names: Vec<String> = if self.snap.sensors.is_empty() {
                    vec!["SOC".into(), "DDR".into(), "Charger".into(), "Regulator".into()]
                } else {
                    self.snap.sensors.iter().map(|s| s.name.clone()).collect()
                };
                for name in names {
                    let mut checked = self.cfg.sensors.iter().any(|s| s.eq_ignore_ascii_case(&name));
                    if ui.checkbox(&mut checked, &name).changed() {
                        if checked { self.cfg.sensors.push(name); }
                        else { self.cfg.sensors.retain(|s| !s.eq_ignore_ascii_case(&name)); }
                        self.cfg_dirty = true;
                    }
                }
            });

            ui.add_space(12.0);
            egui::Grid::new("tuning_grid").spacing([24.0, 10.0]).show(ui, |ui| {
                ui.label(RichText::new(l.t("降温迟滞带宽", "Hysteresis Band")).color(p.text_secondary));
                if ui.add(egui::Slider::new(&mut self.cfg.hysteresis_c, 0.0..=10.0).suffix(" °C")).changed() { self.cfg_dirty = true; }
                ui.end_row();
                ui.label(RichText::new(l.t("单步降速上限", "Max Step-Down")).color(p.text_secondary));
                if ui.add(egui::Slider::new(&mut self.cfg.max_step_down, 1..=25).suffix(" %")).changed() { self.cfg_dirty = true; }
                ui.end_row();
                ui.label(RichText::new(l.t("高温紧急全速阈值", "Emergency 100% Temp")).color(p.text_secondary));
                if ui.add(egui::Slider::new(&mut self.cfg.emergency_temp_c, 75.0..=98.0).suffix(" °C")).changed() { self.cfg_dirty = true; }
                ui.end_row();
                ui.label(RichText::new(l.t("后台采样周期", "Poll Interval")).color(p.text_secondary));
                if ui.add(egui::Slider::new(&mut self.cfg.poll_interval_ms, 500..=5000).suffix(" ms")).changed() { self.cfg_dirty = true; }
                ui.end_row();
            });

            ui.add_space(14.0);
            if primary_button(ui, p, l.t("保存参数", "Save Tuning")).clicked() {
                let msg = l.t("高级温控参数已更新并热生效", "Tuning parameters saved and applied").to_string();
                self.save_config(&msg);
            }
        });
    }

    fn draw_interactive_curve_canvas(&mut self, ui: &mut egui::Ui, p: &Palette, height: f32) {
        let desired_size = Vec2::new(ui.available_width(), height);
        let (rect, response) = ui.allocate_exact_size(desired_size, Sense::click_and_drag());
        let painter = ui.painter_at(rect);

        let pad_l = 44.0;
        let pad_r = 16.0;
        let pad_t = 14.0;
        let pad_b = 26.0;
        let plot = Rect::from_min_max(
            Pos2::new(rect.left() + pad_l, rect.top() + pad_t),
            Pos2::new(rect.right() - pad_r, rect.bottom() - pad_b),
        );

        painter.rect_filled(rect, CornerRadius::same(8), p.canvas);
        painter.rect_stroke(plot, CornerRadius::ZERO, Stroke::new(1.0_f32, p.border_subtle), egui::StrokeKind::Outside);

        let t_min = 25.0_f32;
        let t_max = 95.0_f32;
        let to_pos = |t: f32, d: f32| -> Pos2 {
            let x = plot.left() + ((t - t_min) / (t_max - t_min)).clamp(0.0, 1.0) * plot.width();
            let y = plot.bottom() - (d / 100.0).clamp(0.0, 1.0) * plot.height();
            Pos2::new(x, y)
        };
        let from_pos = |pos: Pos2| -> (f32, u8) {
            let t = t_min + ((pos.x - plot.left()) / plot.width()).clamp(0.0, 1.0) * (t_max - t_min);
            let d = (1.0 - ((pos.y - plot.top()) / plot.height()).clamp(0.0, 1.0)) * 100.0;
            ((t * 2.0).round() / 2.0, d.round().clamp(0.0, 100.0) as u8)
        };

        for d in [0, 25, 50, 75, 100] {
            let y = to_pos(t_min, d as f32).y;
            painter.line_segment([Pos2::new(plot.left(), y), Pos2::new(plot.right(), y)], Stroke::new(0.7_f32, p.grid_line));
            painter.text(Pos2::new(rect.left() + 8.0, y), egui::Align2::LEFT_CENTER, format!("{d}%"), egui::FontId::proportional(11.0), p.text_muted);
        }
        for t in [30, 40, 50, 60, 70, 80, 90] {
            let x = to_pos(t as f32, 0.0).x;
            painter.line_segment([Pos2::new(x, plot.top()), Pos2::new(x, plot.bottom())], Stroke::new(0.7_f32, p.grid_line));
            painter.text(Pos2::new(x, rect.bottom() - 10.0), egui::Align2::CENTER_CENTER, format!("{t}°C"), egui::FontId::proportional(11.0), p.text_muted);
        }

        if self.cfg.curve.len() >= 2 {
            let pts: Vec<Pos2> = self.cfg.curve.iter().map(|pt| to_pos(pt.temp_c, pt.duty as f32)).collect();
            for pair in pts.windows(2) {
                painter.line_segment([pair[0], pair[1]], Stroke::new(2.4_f32, p.blue));
            }
        }

        if response.drag_started() {
            if let Some(pos) = response.interact_pointer_pos() {
                let mut best: Option<(usize, f32)> = None;
                for (i, pt) in self.cfg.curve.iter().enumerate() {
                    let dist = to_pos(pt.temp_c, pt.duty as f32).distance(pos);
                    if dist < 18.0 && best.map_or(true, |b| dist < b.1) { best = Some((i, dist)); }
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

        let hover_pos = response.hover_pos();
        for (i, pt) in self.cfg.curve.iter().enumerate() {
            let pos = to_pos(pt.temp_c, pt.duty as f32);
            let active = self.dragging_point == Some(i);
            let hovered = hover_pos.map_or(false, |hp| hp.distance(pos) < 16.0);
            let glow = ui.ctx().animate_bool_with_time(egui::Id::new(("curve_pt_glow", i)), active || hovered, 0.14);
            if glow > 0.02 {
                painter.circle_filled(pos, 5.5 + 6.5 * glow, Color32::from_rgba_unmultiplied(p.blue.r(), p.blue.g(), p.blue.b(), (52.0 * glow) as u8));
            }
            let rad = 5.5 + 1.8 * glow;
            painter.circle_filled(pos, rad, if active { p.card } else { p.blue });
            painter.circle_stroke(pos, rad, Stroke::new(1.5_f32, if active { p.blue } else { p.canvas }));
            if active || hovered {
                painter.text(
                    Pos2::new(pos.x, pos.y - 17.0),
                    egui::Align2::CENTER_CENTER,
                    format!("{:.0}°C · {}%", pt.temp_c, pt.duty),
                    egui::FontId::proportional(11.5),
                    p.text_primary,
                );
            }
        }

        if self.snap.target_temp_c > 0.0 {
            let live_d = self.snap.applied_duty.unwrap_or_else(|| self.cfg.interpolate_duty(self.snap.target_temp_c)) as f32;
            let smooth_t = ui.ctx().animate_value_with_time(egui::Id::new("live_temp_dot"), self.snap.target_temp_c, 0.35);
            let smooth_d = ui.ctx().animate_value_with_time(egui::Id::new("live_duty_dot"), live_d, 0.35);
            let lp = to_pos(smooth_t, smooth_d);
            painter.line_segment([Pos2::new(lp.x, plot.top()), Pos2::new(lp.x, plot.bottom())], Stroke::new(1.0_f32, Color32::from_rgba_unmultiplied(p.rose.r(), p.rose.g(), p.rose.b(), 85)));
            painter.circle_filled(lp, 5.0, p.rose);
            painter.circle_stroke(lp, 8.5, Stroke::new(1.5_f32, Color32::from_rgba_unmultiplied(p.rose.r(), p.rose.g(), p.rose.b(), 140)));
        }
    }

    fn render_battery(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let l = self.lang;
        ui.label(RichText::new(l.t("电池管理", "Battery")).size(21.0).strong().color(p.text_primary));
        ui.add_space(12.0);

        if let Some(b) = self.snap.battery.clone() {
            ui.columns(4, |cols| {
                metric_card(&mut cols[0], p, l.t("当前电量", "Charge"), &format!("{:.1}%", b.charge_pct), p.green);
                metric_card(&mut cols[1], p, l.t("电池健康度", "Health"), &format!("{:.1}%", b.health_pct), p.blue);
                metric_card(&mut cols[2], p, l.t("实时功率", "Power"), &format!("{:+.2} W", b.power_w), p.amber);
                let cyc = match l {
                    Lang::Zh => format!("{} 次", b.cycle_count),
                    Lang::En => format!("{}", b.cycle_count),
                };
                metric_card(&mut cols[3], p, l.t("循环次数", "Cycle Count"), &cyc, p.text_primary);
            });
            ui.add_space(12.0);

            full_card(ui, p, |ui| {
                let st = if b.charging { l.t("正在充电", "Charging") }
                    else if b.discharging { l.t("正在放电", "Discharging") }
                    else { l.t("已充满 / 待机", "Idle / Full") };
                let ac = if b.ac_present { l.t("已接入", "Connected") } else { l.t("未接入", "Unplugged") };
                ui.columns(2, |cols| {
                    cols[0].label(RichText::new(match l {
                        Lang::Zh => format!("电池型号：{}（{} · {}）", b.model, b.manufacturer, b.chemistry),
                        Lang::En => format!("Model: {} ({} · {})", b.model, b.manufacturer, b.chemistry),
                    }).size(13.0).color(p.text_primary));
                    cols[0].add_space(4.0);
                    cols[0].label(RichText::new(match l {
                        Lang::Zh => format!("容量：{} / {} mAh（设计 {} mAh）", b.remaining_mah, b.last_full_mah, b.design_cap_mah),
                        Lang::En => format!("Capacity: {} / {} mAh (Design {} mAh)", b.remaining_mah, b.last_full_mah, b.design_cap_mah),
                    }).size(12.5).color(p.text_secondary));

                    cols[1].label(RichText::new(match l {
                        Lang::Zh => format!("供电状态：{} · 电源适配器：{}", st, ac),
                        Lang::En => format!("Status: {} · AC Adapter: {}", st, ac),
                    }).size(13.0).color(p.text_primary));
                    cols[1].add_space(4.0);
                    cols[1].label(RichText::new(match l {
                        Lang::Zh => format!("实时电压：{} mV · 实时电流：{} mA", b.voltage_mv, b.current_ma),
                        Lang::En => format!("Voltage: {} mV · Current: {} mA", b.voltage_mv, b.current_ma),
                    }).size(12.5).color(p.text_secondary));
                });
            });
        } else {
            full_card(ui, p, |ui| {
                ui.label(RichText::new(l.t("暂未读取到电池信息，请确认后台服务在线。", "Battery data unavailable. Check CrosEcFan service.")).color(p.text_muted));
            });
        }

        ui.add_space(12.0);
        full_card(ui, p, |ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new(l.t("充电上限养护", "Charge Sustainer")).size(14.5).strong().color(p.text_primary));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let cur_sustain = if self.snap.charge_control.upper_soc > 0 {
                        match l {
                            Lang::Zh => format!("已开启 {}%–{}%", self.snap.charge_control.lower_soc, self.snap.charge_control.upper_soc),
                            Lang::En => format!("Active {}%–{}%", self.snap.charge_control.lower_soc, self.snap.charge_control.upper_soc),
                        }
                    } else {
                        l.t("未限制（充至 100%）", "Unrestricted (100%)").to_string()
                    };
                    ui.label(RichText::new(cur_sustain).size(12.0).color(p.text_muted));
                });
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                ui.label(RichText::new(l.t("恢复充电下限", "Lower Limit")).color(p.text_secondary));
                ui.add(egui::DragValue::new(&mut self.sustain_lower).range(20..=95).suffix(" %"));
                ui.add_space(12.0);
                ui.label(RichText::new(l.t("停止充电上限", "Upper Limit")).color(p.text_secondary));
                ui.add(egui::DragValue::new(&mut self.sustain_upper).range(30..=100).suffix(" %"));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if subtle_button(ui, p, l.t("取消限制", "Disable")).clicked() {
                        let tok = read_token();
                        match ipc_call(IpcRequest::SetChargeControl { token: tok, mode: "normal".into(), lower: -1, upper: -1 }) {
                            Ok(r) if r.ok => { self.set_banner(l.t("已恢复满充至 100%", "Charge limit disabled")); self.poll_snapshot(); }
                            Ok(r) => self.set_banner(r.error),
                            Err(e) => self.set_banner(e),
                        }
                    }
                    if primary_button(ui, p, l.t("启用养护", "Apply Limit")).clicked() {
                        let lo = self.sustain_lower.min(self.sustain_upper - 2).clamp(20, 95) as i8;
                        let hi = self.sustain_upper.clamp(30, 100) as i8;
                        let tok = read_token();
                        match ipc_call(IpcRequest::SetChargeControl { token: tok, mode: "normal".into(), lower: lo, upper: hi }) {
                            Ok(r) if r.ok => {
                                self.set_banner(match l {
                                    Lang::Zh => format!("已开启电池养护：{lo}%–{hi}%"),
                                    Lang::En => format!("Charge sustainer active: {lo}%–{hi}%"),
                                });
                                self.poll_snapshot();
                            }
                            Ok(r) => self.set_banner(r.error),
                            Err(e) => self.set_banner(e),
                        }
                    }
                });
            });

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(10.0);

            ui.horizontal(|ui| {
                ui.label(RichText::new(l.t("工作模式", "Battery Mode")).color(p.text_secondary));
                let modes = ["normal", "idle", "discharge"];
                let labels = [l.t("常规模式", "Normal"), l.t("旁路停充", "Idle"), l.t("强制放电", "Discharge")];
                egui::ComboBox::from_id_salt("batt_mode_cb")
                    .selected_text(labels[self.batt_mode_idx])
                    .width(130.0)
                    .show_ui(ui, |ui| {
                        for (i, lb) in labels.iter().enumerate() {
                            ui.selectable_value(&mut self.batt_mode_idx, i, *lb);
                        }
                    });
                if subtle_button(ui, p, l.t("应用模式", "Apply")).clicked() {
                    let tok = read_token();
                    let m = modes[self.batt_mode_idx].to_string();
                    match ipc_call(IpcRequest::SetChargeControl { token: tok, mode: m, lower: -1, upper: -1 }) {
                        Ok(r) if r.ok => { self.set_banner(l.t("电池工作模式已更新", "Battery mode updated")); self.poll_snapshot(); }
                        Ok(r) => self.set_banner(r.error),
                        Err(e) => self.set_banner(e),
                    }
                }

                ui.add_space(20.0);
                ui.label(RichText::new(l.t("充电电流上限", "Current Limit")).color(p.text_secondary));
                ui.add(egui::DragValue::new(&mut self.charge_limit_ma).range(500..=10000).speed(100).suffix(" mA"));
                if subtle_button(ui, p, l.t("应用", "Apply")).clicked() {
                    let tok = read_token();
                    match ipc_call(IpcRequest::SetChargeCurrentLimit { token: tok, ma: self.charge_limit_ma }) {
                        Ok(r) if r.ok => self.set_banner(match l {
                            Lang::Zh => format!("充电电流上限已设为 {} mA", self.charge_limit_ma),
                            Lang::En => format!("Charge current limit set to {} mA", self.charge_limit_ma),
                        }),
                        Ok(r) => self.set_banner(r.error),
                        Err(e) => self.set_banner(e),
                    }
                }
            });
        });

        ui.add_space(12.0);
        full_card(ui, p, |ui| {
            let pwr = self.snap.charger_power.clone();
            let prochot_bad = pwr.prochot_asserted == Some(true)
                || (pwr.supported && pwr.ac && pwr.input_current_ma > 0 && (pwr.input_current_ma as u32) < self.cfg.prochot_min_input_ma);
            ui.horizontal(|ui| {
                ui.label(RichText::new(l.t("USB-C 限流与 PROCHOT 自动守护", "USB-C PD & PROCHOT Auto-Guard")).size(14.5).strong().color(p.text_primary));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let (badge, col) = if prochot_bad {
                        (l.t("● PROCHOT 锁频告警", "● PROCHOT THROTTLED"), p.rose)
                    } else if pwr.supported {
                        (l.t("● 供电正常（无锁频）", "● Healthy (No PROCHOT)"), p.green)
                    } else {
                        (l.t("● 等待读取", "● Unavailable"), p.text_muted)
                    };
                    ui.label(RichText::new(badge).size(12.0).strong().color(col));
                });
            });
            ui.add_space(8.0);
            ui.columns(2, |cols| {
                cols[0].label(RichText::new(match l {
                    Lang::Zh => format!("USB-C 输入电流限额：{} mA", pwr.input_current_ma),
                    Lang::En => format!("USB-C Input Current Limit: {} mA", pwr.input_current_ma),
                }).size(12.5).color(if prochot_bad { p.rose } else { p.text_primary }));
                cols[0].add_space(4.0);
                cols[0].label(RichText::new(match l {
                    Lang::Zh => format!("PD 协商规格：{:.1} V / {:.1} A（{:.0} W）", pwr.pd_voltage_mv as f32 / 1000.0, pwr.pd_current_max_ma as f32 / 1000.0, (pwr.pd_voltage_mv as f32 * pwr.pd_current_max_ma as f32) / 1_000_000.0),
                    Lang::En => format!("PD Negotiated: {:.1} V / {:.1} A ({:.0} W)", pwr.pd_voltage_mv as f32 / 1000.0, pwr.pd_current_max_ma as f32 / 1000.0, (pwr.pd_voltage_mv as f32 * pwr.pd_current_max_ma as f32) / 1_000_000.0),
                }).size(12.0).color(p.text_secondary));

                let ph_str = match pwr.prochot_asserted {
                    Some(true) => l.t("EC_PROCHOT_IN_L = LOW（硬件锁频中！）", "EC_PROCHOT_IN_L = LOW (Throttled!)"),
                    Some(false) => l.t("EC_PROCHOT_IN_L = HIGH（正常）", "EC_PROCHOT_IN_L = HIGH (Normal)"),
                    None => l.t("EC_PROCHOT_IN_L：未知", "EC_PROCHOT_IN_L: N/A"),
                };
                cols[1].label(RichText::new(ph_str).size(12.5).color(if pwr.prochot_asserted == Some(true) { p.rose } else { p.text_primary }));
                cols[1].add_space(4.0);
                let heal_txt = match l {
                    Lang::Zh => if self.snap.last_prochot_heal.is_empty() {
                        format!("已自动自愈次数：{} 次", self.snap.prochot_heals)
                    } else {
                        format!("已自愈 {} 次 · 最近：{}", self.snap.prochot_heals, self.snap.last_prochot_heal)
                    },
                    Lang::En => if self.snap.last_prochot_heal.is_empty() {
                        format!("Auto-heals: {}", self.snap.prochot_heals)
                    } else {
                        format!("Heals: {} · Last: {}", self.snap.prochot_heals, self.snap.last_prochot_heal)
                    },
                };
                cols[1].label(RichText::new(heal_txt).size(12.0).color(p.text_secondary));
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let mut guard_on = self.cfg.prochot_guard_enabled;
                if ui.checkbox(&mut guard_on, l.t("后台自动修复 150mA 掉电锁频（推荐开启）", "Auto-heal 150mA PD collapse & PROCHOT (Recommended)")).changed() {
                    self.cfg.prochot_guard_enabled = guard_on;
                    let tok = read_token();
                    match ipc_call(IpcRequest::SetProchotGuard { token: tok, enabled: guard_on }) {
                        Ok(r) if r.ok => {
                            if let Some(c) = r.config { self.cfg = c; }
                            self.set_banner(if guard_on {
                                l.t("已启用 PROCHOT 150mA 自动守护", "PROCHOT 150mA Auto-Guard enabled")
                            } else {
                                l.t("已关闭 PROCHOT 自动守护", "PROCHOT Auto-Guard disabled")
                            });
                        }
                        Ok(r) => self.set_banner(r.error),
                        Err(e) => self.set_banner(e),
                    }
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if primary_button(ui, p, l.t("立即解除限流", "Restore Input Current")).clicked() {
                        let tok = read_token();
                        match ipc_call(IpcRequest::HealProchot { token: tok, target_ma: None }) {
                            Ok(r) if r.ok => {
                                self.set_banner(r.text.unwrap_or_else(|| l.t("已恢复 USB-C 输入电流限额", "Restored USB-C input current").into()));
                                self.poll_snapshot();
                            }
                            Ok(r) => self.set_banner(r.error),
                            Err(e) => self.set_banner(e),
                        }
                    }
                });
            });
        });
    }

    fn render_diagnostics(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let l = self.lang;
        ui.label(RichText::new(l.t("硬件诊断", "Diagnostics")).size(21.0).strong().color(p.text_primary));
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            let cur_lbl = match l { Lang::Zh => DIAG_ITEMS[self.diag_idx].1, Lang::En => DIAG_ITEMS[self.diag_idx].2 };
            egui::ComboBox::from_id_salt("diag_select")
                .width(230.0)
                .selected_text(cur_lbl)
                .show_ui(ui, |ui| {
                    for (i, item) in DIAG_ITEMS.iter().enumerate() {
                        let txt = match l { Lang::Zh => item.1, Lang::En => item.2 };
                        ui.selectable_value(&mut self.diag_idx, i, txt);
                    }
                });
            if primary_button(ui, p, l.t("采集诊断", "Run Diagnostic")).clicked() {
                let kind = DIAG_ITEMS[self.diag_idx].0.to_string();
                let tok = read_token();
                match ipc_call(IpcRequest::RunDiag { token: tok, kind }) {
                    Ok(r) if r.ok => {
                        self.diag_output = r.text.unwrap_or_default();
                        self.set_banner(l.t("诊断信息采集完成", "Diagnostic snapshot captured"));
                    }
                    Ok(r) => self.diag_output = r.error,
                    Err(e) => self.diag_output = e,
                }
            }
            if subtle_button(ui, p, l.t("复制结果", "Copy")).clicked() {
                ui.ctx().copy_text(self.diag_output.clone());
                self.set_banner(l.t("已复制到剪贴板", "Copied to clipboard"));
            }
        });
        ui.add_space(12.0);
        full_card(ui, p, |ui| {
            let placeholder = l.t("选择上方诊断项后点击「采集诊断」，仅按需触发零后台开销。", "Select an item and click Run Diagnostic (on-demand only, zero background polling).");
            if self.diag_output.is_empty() {
                ui.label(RichText::new(placeholder).color(p.text_muted));
            } else {
                egui::ScrollArea::both().max_height(420.0).auto_shrink([false, false]).show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut self.diag_output)
                            .font(egui::TextStyle::Monospace)
                            .desired_width(f32::INFINITY)
                            .frame(false)
                            .interactive(true),
                    );
                });
            }
        });
    }

    fn render_settings(&mut self, ui: &mut egui::Ui, p: &Palette) {
        let l = self.lang;
        ui.label(RichText::new(l.t("偏好设置", "Settings")).size(21.0).strong().color(p.text_primary));
        ui.add_space(12.0);

        full_card(ui, p, |ui| {
            ui.label(RichText::new(l.t("外观与语言", "Appearance & Language")).size(14.5).strong().color(p.text_primary));
            ui.add_space(12.0);
            let mut picked_theme = None;
            let mut picked_lang = None;
            let mut picked_font = None;
            let mut picked_scale = None;
            egui::Grid::new("settings_appearance_grid").spacing([20.0, 12.0]).show(ui, |ui| {
                ui.label(RichText::new(l.t("外观主题", "Theme")).color(p.text_secondary));
                pill_tray(ui, p, |ui| {
                    if segmented_pill(ui, p, l.t("跟随系统", "System"), self.theme_mode == ThemeMode::System, 76.0).clicked() { picked_theme = Some(ThemeMode::System); }
                    if segmented_pill(ui, p, l.t("浅色", "Light"), self.theme_mode == ThemeMode::Light, 68.0).clicked() { picked_theme = Some(ThemeMode::Light); }
                    if segmented_pill(ui, p, l.t("深色", "Dark"), self.theme_mode == ThemeMode::Dark, 68.0).clicked() { picked_theme = Some(ThemeMode::Dark); }
                });
                ui.end_row();

                ui.label(RichText::new(l.t("显示语言", "Language")).color(p.text_secondary));
                pill_tray(ui, p, |ui| {
                    if segmented_pill(ui, p, "简体中文", self.lang == Lang::Zh, 80.0).clicked() { picked_lang = Some(Lang::Zh); }
                    if segmented_pill(ui, p, "English", self.lang == Lang::En, 80.0).clicked() { picked_lang = Some(Lang::En); }
                });
                ui.end_row();

                ui.label(RichText::new(l.t("界面字体", "Font Family")).color(p.text_secondary));
                pill_tray(ui, p, |ui| {
                    for fp in [FontPreset::ZhiSong, FontPreset::WenKai, FontPreset::STFangsong, FontPreset::SystemSans] {
                        if segmented_pill(ui, p, fp.label(l), self.font_preset == fp, 90.0).clicked() {
                            picked_font = Some(fp);
                        }
                    }
                });
                ui.end_row();

                ui.label(RichText::new(l.t("界面缩放", "Interface Scale")).color(p.text_secondary));
                pill_tray(ui, p, |ui| {
                    for (scale, lbl) in [(0.9, "90%"), (1.0, "100%"), (1.15, "115%"), (1.25, "125%"), (1.5, "150%")] {
                        if segmented_pill(ui, p, lbl, (self.ui_scale - scale).abs() < 0.02, 54.0).clicked() {
                            picked_scale = Some(scale);
                        }
                    }
                });
                ui.end_row();
            });
            if let Some(th) = picked_theme { self.set_theme(th); }
            if let Some(lg) = picked_lang { self.set_lang(lg); }
            if let Some(fp) = picked_font { self.set_font(ui.ctx(), fp); }
            if let Some(sc) = picked_scale {
                self.ui_scale = sc;
                self.cfg.ui_scale = sc;
                ui.ctx().set_pixels_per_point(sc);
                let msg = l.t("已保存界面缩放", "Interface scale saved");
                self.save_config(msg);
            }

            if !self.loaded_font_names.is_empty() {
                ui.add_space(8.0);
                ui.label(RichText::new(match l {
                    Lang::Zh => format!("当前字体链：{}", self.loaded_font_names.join(" → ")),
                    Lang::En => format!("Active font chain: {}", self.loaded_font_names.join(" -> ")),
                }).size(11.5).color(p.text_muted));
            }
        });

        ui.add_space(12.0);
        full_card(ui, p, |ui| {
            ui.label(RichText::new(l.t("启动与托盘行为", "Startup & Tray")).size(14.5).strong().color(p.text_primary));
            ui.add_space(10.0);
            if ui.checkbox(&mut self.autostart_enabled, l.t("开机自动静默启动到系统托盘", "Launch minimized to system tray on login")).changed() {
                match set_autostart_enabled(self.autostart_enabled) {
                    Ok(()) => self.set_banner(if self.autostart_enabled {
                        l.t("已开启开机自启", "Startup enabled")
                    } else {
                        l.t("已关闭开机自启", "Startup disabled")
                    }),
                    Err(e) => {
                        self.autostart_enabled = !self.autostart_enabled;
                        self.set_banner(e);
                    }
                }
            }
            ui.add_space(6.0);
            if ui
                .checkbox(&mut self.minimize_to_tray, l.t("关闭窗口时隐藏到系统托盘", "Minimize to tray when closing window"))
                .changed()
            {
                self.cfg.minimize_to_tray = self.minimize_to_tray;
                let msg = l.t("已保存托盘设置", "Tray setting saved");
                self.save_config(msg);
            }
            ui.add_space(6.0);
            let idle_label = l.t("失焦/隐藏后自动退出 GUI", "Auto-exit GUI when unfocused/hidden");
            let mut idle_changed = ui.checkbox(&mut self.cfg.gui_idle_exit_enabled, idle_label).changed();
            let idle_enabled = self.cfg.gui_idle_exit_enabled;
            let secs_label = l.t("超时（秒）", "Timeout (s)");
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add_enabled_ui(idle_enabled, |ui| {
                    ui.label(RichText::new(secs_label).size(12.5).color(p.text_secondary));
                    if ui
                        .add(egui::DragValue::new(&mut self.cfg.gui_idle_timeout_secs).range(5..=3600))
                        .changed()
                    {
                        idle_changed = true;
                    }
                });
            });
            if idle_changed {
                let msg = l.t("已保存 GUI 空闲退出设置", "GUI idle-exit setting saved");
                self.save_config(msg);
            }

            ui.add_space(12.0);
            ui.separator();
            ui.add_space(10.0);
            ui.label(RichText::new(format!("{}: {}", l.t("配置文件", "Config File"), Config::default_path().display())).size(12.0).color(p.text_muted));
            ui.add_space(4.0);
            ui.label(RichText::new(l.t(
                "风扇温控由独立系统服务 CrosEcFan 全天候接管，退出本窗口不影响散热曲线运行。",
                "Thermal control runs continuously in the CrosEcFan system service even after exiting this UI.",
            )).size(12.0).color(p.text_muted));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if subtle_button(ui, p, l.t("打开配置目录", "Open Config Folder")).clicked() {
                    #[cfg(windows)]
                    let _ = Command::new("explorer.exe").arg(Config::data_dir()).spawn();
                }
                if subtle_button(ui, p, l.t("隐藏到托盘", "Minimize to Tray")).clicked() {
                    tray::platform::hide_app_window(Some(ui.ctx()), &self.tray);
                }
            });
        });

        ui.add_space(12.0);
        full_card(ui, p, |ui| {
            ui.label(RichText::new(l.t("关于与更新", "About & Updates")).size(14.5).strong().color(p.text_primary));
            ui.add_space(10.0);
            ui.label(RichText::new(format!("{}: v{}", l.t("当前版本", "Current version"), env!("CARGO_PKG_VERSION"))).size(13.0).color(p.text_secondary));
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                let label = if self.update_checking {
                    l.t("检查中…", "Checking…")
                } else {
                    l.t("检查更新", "Check for Updates")
                };
                if subtle_button(ui, p, label).clicked() && !self.update_checking {
                    self.start_update_check(ui.ctx());
                }
                if let Some(url) = self.update_url.clone() {
                    if subtle_button(ui, p, l.t("打开下载页", "Open Releases")).clicked() {
                        #[cfg(windows)]
                        let _ = Command::new("cmd").args(["/c", "start", "", &url]).spawn();
                    }
                }
            });
            if let Some(status) = &self.update_status {
                ui.add_space(6.0);
                ui.label(RichText::new(status).size(12.0).color(p.text_muted));
            }
            ui.add_space(10.0);
            ui.separator();
            ui.add_space(8.0);
            if ui
                .checkbox(
                    &mut self.cfg.mem_log_enabled,
                    l.t("记录内存日志（每 30 秒写入 logs/mem.log）", "Log memory usage every 30 s (logs/mem.log)"),
                )
                .changed()
            {
                memlog::set_enabled(self.cfg.mem_log_enabled);
                self.cfg_dirty = true;
            }
            ui.add_space(4.0);
            ui.label(RichText::new(format!("{}: {}", l.t("日志文件", "Log file"), memlog::log_path().display())).size(11.5).color(p.text_muted));
            ui.add_space(4.0);
            if subtle_button(ui, p, l.t("打开日志目录", "Open Log Folder")).clicked() {
                #[cfg(windows)]
                {
                    let dir = memlog::log_dir();
                    let _ = fs::create_dir_all(&dir);
                    let _ = Command::new("explorer.exe").arg(dir).spawn();
                }
            }
        });
    }

    fn start_update_check(&mut self, ctx: &egui::Context) {
        if self.update_checking {
            return;
        }
        self.update_checking = true;
        self.update_status = Some(match self.lang {
            Lang::Zh => "正在检查更新…".to_string(),
            Lang::En => "Checking for updates…".to_string(),
        });
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        let ctx = ctx.clone();
        thread::spawn(move || {
            let result = fetch_latest_release();
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }
}

impl Drop for ChrultrabookApp {
    fn drop(&mut self) {
        self.tray.want_quit.store(true, Ordering::SeqCst);
    }
}

impl eframe::App for ChrultrabookApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Give the 30 s memory logger the current page/font/scale/window so a spike is attributable.
        let win = ctx.screen_rect().size();
        let page = match (self.tab, self.fan_subtab) {
            (NavTab::Home, _) => "home",
            (NavTab::CustomFan, FanSubTab::Curves) => "fan:curves",
            (NavTab::CustomFan, FanSubTab::Profiles) => "fan:profiles",
            (NavTab::CustomFan, FanSubTab::Tuning) => "fan:tuning",
            (NavTab::Battery, _) => "battery",
            (NavTab::Diagnostics, _) => "diag",
            (NavTab::Settings, _) => "settings",
        };
        memlog::set_context(format!(
            "page={} font={} scale={:.2} win={:.0}x{:.0} diag_bytes={}",
            page,
            self.font_preset.code(),
            self.ui_scale,
            win.x,
            win.y,
            self.diag_output.len()
        ));
        // 1) Non-blocking drain of background telemetry poller & Session-1 KB hotkey/idle actor (0.0ms UI stall)
        self.drain_bg_poll();
        self.drain_kb_updates();

        // 2) Instant-settle on viewport maximize/restore/resize
        let cur_vp = ctx.screen_rect().size();
        if (cur_vp - self.last_viewport_size).length_sq() > 1.0 {
            self.last_viewport_size = cur_vp;
            ctx.request_repaint();
        }

        // 3) Only mutate global egui Style when theme blend actually changes
        let want_dark = self.theme_mode.is_dark(self.system_dark);
        let dark_t = ctx.animate_value_with_time(egui::Id::new("theme_blend"), if want_dark { 1.0 } else { 0.0 }, 0.20);
        let pal = Palette::lerp(&Palette::light(), &Palette::dark(), dark_t);
        if (dark_t - self.last_theme_t).abs() > 0.0005 {
            apply_fluent_theme(ctx, &pal, dark_t >= 0.5);
            self.last_theme_t = dark_t;
        }

        if !self.icons_applied || self.last_applied_dark != Some(want_dark) {
            if tray::platform::apply_win11_window_chrome(want_dark, !self.icons_applied) {
                self.icons_applied = true;
                self.last_applied_dark = Some(want_dark);
            }
        }

        if ctx.input(|i| i.viewport().close_requested()) {
            if self.minimize_to_tray && !self.tray.want_quit.load(Ordering::Relaxed) {
                // Lightweight tray: hand over to the thin tray-only process and let this
                // GUI process exit so the egui/wgpu footprint is released.
                tray::platform::spawn_tray_only();
                self.tray.want_quit.store(true, Ordering::SeqCst);
            } else {
                self.tray.want_quit.store(true, Ordering::SeqCst);
            }
        }

        // Idle auto-exit: when the window is unfocused or hidden for gui_idle_timeout_secs,
        // hand over to the thin tray process and let this GUI process exit.
        if self.cfg.gui_idle_exit_enabled
            && self.cfg.gui_idle_timeout_secs > 0
            && !self.tray.want_quit.load(Ordering::Relaxed)
        {
            let (focused, interacted) = ctx.input(|i| {
                (
                    i.viewport().focused.unwrap_or(true),
                    !i.events.is_empty() || i.pointer.any_down() || i.pointer.delta() != Vec2::ZERO,
                )
            });
            if interacted || focused {
                self.gui_idle_since = None;
            } else {
                let since = *self.gui_idle_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_secs(self.cfg.gui_idle_timeout_secs) {
                    tray::platform::spawn_tray_only();
                    self.tray.want_quit.store(true, Ordering::SeqCst);
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                ctx.request_repaint_after(Duration::from_millis(500));
            }
        }

        // Poll the background update check result.
        let update_result = self.update_rx.as_ref().and_then(|rx| rx.try_recv().ok());
        if let Some(result) = update_result {
            self.update_rx = None;
            self.update_checking = false;
            match result {
                Some((tag, url)) => {
                    if tag != env!("CARGO_PKG_VERSION") {
                        self.update_status = Some(match self.lang {
                            Lang::Zh => format!("发现新版本 v{tag}（当前 v{}）", env!("CARGO_PKG_VERSION")),
                            Lang::En => format!("New version v{tag} available (current v{})", env!("CARGO_PKG_VERSION")),
                        });
                        self.update_url = Some(url);
                    } else {
                        self.update_status = Some(match self.lang {
                            Lang::Zh => "已是最新版本".to_string(),
                            Lang::En => "You are on the latest version".to_string(),
                        });
                        self.update_url = None;
                    }
                }
                None => {
                    self.update_status = Some(match self.lang {
                        Lang::Zh => "检查更新失败（网络或 GitHub API 不可用）".to_string(),
                        Lang::En => "Update check failed (network / GitHub API unavailable)".to_string(),
                    });
                }
            }
        }

        let pending = self.tray.pending_mode.lock().ok().and_then(|mut pm| pm.take());
        if let Some(m) = pending {
            self.cfg.mode = m;
            self.poll_snapshot();
        }

        egui::SidePanel::left("nav_panel")
            .resizable(false)
            .show_separator_line(false)
            .exact_width(196.0)
            .frame(
                egui::Frame::new()
                    .fill(pal.sidebar)
                    .stroke(Stroke::new(1.0_f32, pal.border_subtle))
                    .inner_margin(egui::Margin::same(10)),
            )
            .show(ctx, |ui| self.render_sidebar(ui, &pal));

        if !self.status_banner.is_empty() && self.banner_anim_start.elapsed() >= Duration::from_millis(4500) {
            self.status_banner.clear();
        }
        if !self.status_banner.is_empty() {
            let bt = (self.banner_anim_start.elapsed().as_secs_f32() / 0.18).clamp(0.0, 1.0);
            if bt < 1.0 { ctx.request_repaint(); }
            egui::TopBottomPanel::bottom("status_bar")
                .frame(
                    egui::Frame::new()
                        .fill(pal.sidebar)
                        .stroke(Stroke::new(1.0_f32, pal.border_subtle))
                        .inner_margin(egui::Margin::symmetric(16, 7)),
                )
                .show(ctx, |ui| {
                    ui.multiply_opacity(ease_out_cubic(bt));
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(&self.status_banner).size(12.0).color(pal.blue));
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            if ui.add(egui::Button::new(RichText::new("×").color(pal.text_muted)).frame(false)).clicked() {
                                self.status_banner.clear();
                            }
                        });
                    });
                });
        }

        let t = (self.tab_anim_start.elapsed().as_secs_f32() / TAB_ANIM_SEC).clamp(0.0, 1.0);
        let ease = ease_out_cubic(t);
        if t < 1.0 {
            ctx.request_repaint();
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(pal.canvas).inner_margin(egui::Margin::same(20)))
            .show(ctx, |ui| {
                // Pin exact live width BEFORE ScrollArea so maximize/restore NEVER clips or lags by 1-2 frames!
                let live_w = ui.available_width().max(320.0);
                ui.scope(|ui| {
                    if t < 1.0 {
                        // Crisp non-relayout micro-fade (starts at 0.62 — zero black flash, zero width thrashing)
                        ui.multiply_opacity(0.62 + 0.38 * ease);
                    }
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let content_w = (live_w - 6.0).max(320.0);
                            ui.set_min_width(content_w);
                            ui.set_max_width(content_w);
                            match self.tab {
                                NavTab::Home => self.render_home(ui, &pal),
                                NavTab::CustomFan => self.render_custom_fan(ui, &pal),
                                NavTab::Battery => self.render_battery(ui, &pal),
                                NavTab::Diagnostics => self.render_diagnostics(ui, &pal),
                                NavTab::Settings => self.render_settings(ui, &pal),
                            }
                        });
                });
            });
    }
}

fn full_card(ui: &mut egui::Ui, p: &Palette, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .corner_radius(CornerRadius::same(12))
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add_contents(ui);
        });
}

fn metric_card(ui: &mut egui::Ui, p: &Palette, title: &str, value: &str, color: Color32) {
    full_card(ui, p, |ui| {
        ui.label(RichText::new(title).size(11.5).color(p.text_muted));
        ui.add_space(6.0);
        ui.label(RichText::new(value).size(20.0).strong().color(color));
    });
}

fn primary_button(ui: &mut egui::Ui, p: &Palette, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(12.5).strong().color(Color32::WHITE))
            .fill(p.blue)
            .stroke(Stroke::NONE)
            .corner_radius(CornerRadius::same(7))
            .min_size(Vec2::new(64.0, 28.0)),
    )
}

fn subtle_button(ui: &mut egui::Ui, p: &Palette, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(12.5).color(p.text_primary))
            .fill(p.subtle)
            .stroke(Stroke::new(1.0_f32, p.border_strong))
            .corner_radius(CornerRadius::same(7))
            .min_size(Vec2::new(56.0, 28.0)),
    )
}

fn compact_subtle_button(ui: &mut egui::Ui, p: &Palette, text: &str) -> egui::Response {
    ui.add(
        egui::Button::new(RichText::new(text).size(12.0).color(p.text_primary))
            .fill(p.subtle)
            .stroke(Stroke::new(1.0_f32, p.border_strong))
            .corner_radius(CornerRadius::same(6))
            .min_size(Vec2::new(52.0, 24.0)),
    )
}

fn compact_pill(
    ui: &mut egui::Ui,
    p: &Palette,
    id_salt: impl std::hash::Hash,
    text: &str,
    active: bool,
    width: f32,
) -> egui::Response {
    let (_, rect) = ui.allocate_space(Vec2::new(width.max(30.0), 21.0));
    let resp = ui.interact(rect, ui.make_persistent_id(id_salt), Sense::click());
    let bg = if active { p.card } else if resp.hovered() { p.hover } else { Color32::TRANSPARENT };
    ui.painter().rect_filled(rect, CornerRadius::same(5), bg);
    if active {
        ui.painter().rect_stroke(rect, CornerRadius::same(5), Stroke::new(1.0_f32, p.border_strong), egui::StrokeKind::Inside);
    }
    let tc = if active { p.blue } else if resp.hovered() { p.text_primary } else { p.text_muted };
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(11.0), tc);
    resp
}

fn compact_pill_tray(ui: &mut egui::Ui, p: &Palette, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(p.canvas)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .corner_radius(CornerRadius::same(7))
        .inner_margin(egui::Margin::same(2))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 2.0;
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), add_contents);
        });
}

fn segmented_pill(ui: &mut egui::Ui, p: &Palette, text: &str, active: bool, width: f32) -> egui::Response {
    let (_, rect) = ui.allocate_space(Vec2::new(width.max(36.0), 26.0));
    let resp = ui.interact(rect, ui.make_persistent_id(text), Sense::click());
    let bg = if active { p.card } else if resp.hovered() { p.hover } else { Color32::TRANSPARENT };
    ui.painter().rect_filled(rect, CornerRadius::same(6), bg);
    if active {
        ui.painter().rect_stroke(rect, CornerRadius::same(6), Stroke::new(1.0_f32, p.border_strong), egui::StrokeKind::Inside);
    }
    let tc = if active || resp.hovered() { p.text_primary } else { p.text_muted };
    ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, text, egui::FontId::proportional(11.5), tc);
    resp
}

fn pill_tray(ui: &mut egui::Ui, p: &Palette, add_contents: impl FnOnce(&mut egui::Ui)) {
    egui::Frame::new()
        .fill(p.canvas)
        .stroke(Stroke::new(1.0_f32, p.border_subtle))
        .corner_radius(CornerRadius::same(8))
        .inner_margin(egui::Margin::same(3))
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.x = 3.0;
            ui.horizontal(add_contents);
        });
}


fn draw_sparkline_h(ui: &mut egui::Ui, p: &Palette, data: &VecDeque<f32>, min_v: f32, max_v: f32, col: Color32, unit: &str, h: f32) {
    let size = Vec2::new(ui.available_width(), h);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, CornerRadius::same(8), p.canvas);
    painter.rect_stroke(rect, CornerRadius::same(8), Stroke::new(1.0_f32, p.border_subtle), egui::StrokeKind::Inside);

    if data.len() >= 2 {
        let step_x = rect.width() / (data.len().saturating_sub(1).max(1) as f32);
        let pts: Vec<Pos2> = data
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let x = rect.left() + i as f32 * step_x;
                let norm = ((*v - min_v) / (max_v - min_v)).clamp(0.0, 1.0);
                let y = rect.bottom() - 8.0 - norm * (rect.height() - 18.0);
                Pos2::new(x, y)
            })
            .collect();
        for pair in pts.windows(2) {
            painter.line_segment([pair[0], pair[1]], Stroke::new(2.0_f32, col));
        }
    }
    if let Some(last) = data.back() {
        painter.text(
            Pos2::new(rect.right() - 10.0, rect.top() + 8.0),
            egui::Align2::RIGHT_TOP,
            format!("{:.0} {unit}", last),
            egui::FontId::proportional(11.5),
            col,
        );
    }
}

fn find_font_file(filenames: &[&str]) -> Option<(String, std::path::PathBuf)> {
    let mut search_dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Ok(exe) = env::current_exe() {
        if let Some(dir) = exe.parent() {
            search_dirs.push(dir.join("fonts"));
        }
    }
    search_dirs.push(Config::data_dir().join("fonts"));
    if let Ok(local_app) = env::var("LOCALAPPDATA") {
        search_dirs.push(std::path::PathBuf::from(local_app).join("Microsoft").join("Windows").join("Fonts"));
    }
    #[cfg(windows)]
    search_dirs.push(std::path::PathBuf::from(r"C:\Windows\Fonts"));
    #[cfg(not(windows))]
    {
        search_dirs.push(std::path::PathBuf::from("/usr/share/fonts"));
        search_dirs.push(std::path::PathBuf::from("/usr/local/share/fonts"));
    }

    for dir in &search_dirs {
        for name in filenames {
            let p = dir.join(name);
            if p.is_file() {
                return Some(((*name).to_string(), p));
            }
        }
    }
    None
}

/// Cache each font file once as a leaked `'static` slice. egui's `FontData::from_static`
/// borrows it without copying, and caching keeps repeated font-preset switches from leaking
/// a fresh copy every time. Worst case one bounded slice per distinct font file used.
fn cached_font_static(fname: &str, path: &std::path::Path) -> Option<&'static [u8]> {
    static CACHE: std::sync::OnceLock<Mutex<std::collections::HashMap<String, &'static [u8]>>> =
        std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()));
    let mut guard = cache.lock().ok()?;
    if let Some(bytes) = guard.get(fname) {
        return Some(*bytes);
    }
    let bytes = fs::read(path).ok()?;
    let leaked: &'static [u8] = Box::leak(bytes.into_boxed_slice());
    guard.insert(fname.to_string(), leaked);
    Some(leaked)
}

fn apply_font_preset(ctx: &egui::Context, preset: FontPreset) -> Vec<String> {
    let mut fonts = egui::FontDefinitions::default();
    let mut loaded_names: Vec<String> = Vec::new();

    let zhisong_files: &[&str] = &["LXGWNeoZhiSong.ttf", "LXGWNeoZhiSongPlus.ttf", "LXGWNeoZhiSong-Regular.ttf"];
    let wenkai_files: &[&str] = &["LXGWWenKai-Regular.ttf", "LXGWWenKaiGB-Regular.ttf", "LXGWWenKaiLite-Regular.ttf", "LXGWWenKai-Medium.ttf"];
    let fangsong_files: &[&str] = &["STFangsong.TTF", "STFangsong.ttf", "STFANGSO.TTF", "simfang.ttf"];
    let sys_files: &[&str] = &["msyh.ttc", "msyh.ttf", "simhei.ttf", "NotoSansCJK-Regular.ttc"];

    // Priority chain. Each CJK primary covers ASCII + GB2312 + kana + every UI string on its own
    // (verified with ttf-parser). WenKai previously loaded ZhiSong as a second 10.4 MB fallback
    // even though its 47k glyphs cover everything; drop that fallback and keep system sans only
    // for the case where the primary file is missing.
    let chain: Vec<(&str, &[&str])> = match preset {
        FontPreset::ZhiSong => vec![("primary_zhisong", zhisong_files), ("fallback_wenkai", wenkai_files), ("fallback_sys", sys_files)],
        FontPreset::WenKai => vec![("primary_wenkai", wenkai_files), ("fallback_sys", sys_files)],
        FontPreset::STFangsong => vec![("primary_fangsong", fangsong_files), ("fallback_wenkai", wenkai_files), ("fallback_sys", sys_files)],
        FontPreset::SystemSans => vec![("primary_sys", sys_files), ("fallback_wenkai", wenkai_files)],
    };
    // Load exactly one CJK face: the primary, or the first fallback when the primary
    // file is absent. A second CJK face costs 10-26 MB of resident font data.
    let max_fonts = 1;

    let mut insert_keys: Vec<String> = Vec::new();
    for (key, candidates) in chain {
        if let Some((fname, path)) = find_font_file(candidates) {
            if let Some(bytes) = cached_font_static(&fname, &path) {
                // Borrowed 'static slice -> epaint uses ab_glyph::FontRef (zero copy).
                // FontData::from_owned would clone the whole file into ab_glyph::FontVec.
                fonts.font_data.insert(key.to_owned(), Arc::new(egui::FontData::from_static(bytes)));
                insert_keys.push(key.to_owned());
                loaded_names.push(fname);
                // Load at most primary + 1 fallback to keep memory & startup crisp
                if insert_keys.len() >= max_fonts {
                    break;
                }
            }
        }
    }

    let prop = fonts.families.entry(egui::FontFamily::Proportional).or_default();
    for (idx, k) in insert_keys.iter().enumerate() {
        prop.insert(idx, k.clone());
    }
    let mono = fonts.families.entry(egui::FontFamily::Monospace).or_default();
    for k in &insert_keys {
        mono.push(k.clone());
    }

    ctx.set_fonts(fonts);
    loaded_names
}

fn apply_fluent_theme(ctx: &egui::Context, p: &Palette, is_dark: bool) {
    let mut style = (*ctx.style()).clone();
    style.spacing.button_padding = Vec2::new(12.0, 6.0);
    style.spacing.item_spacing = Vec2::new(8.0, 8.0);
    style.spacing.slider_rail_height = 6.0;
    style.visuals = if is_dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    style.visuals.window_fill = p.canvas;
    style.visuals.panel_fill = p.sidebar;
    style.visuals.extreme_bg_color = p.canvas;
    style.visuals.faint_bg_color = p.subtle;
    style.visuals.widgets.noninteractive.bg_fill = p.card;
    style.visuals.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border_subtle);
    style.visuals.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    style.visuals.widgets.inactive.bg_fill = p.subtle;
    style.visuals.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.border_strong);
    style.visuals.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    style.visuals.widgets.inactive.corner_radius = CornerRadius::same(7);
    style.visuals.widgets.hovered.bg_fill = p.hover;
    style.visuals.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.blue);
    style.visuals.widgets.hovered.fg_stroke = Stroke::new(1.0_f32, p.text_primary);
    style.visuals.widgets.hovered.corner_radius = CornerRadius::same(7);
    style.visuals.widgets.active.bg_fill = p.blue;
    style.visuals.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    style.visuals.widgets.active.corner_radius = CornerRadius::same(7);
    style.visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(p.blue.r(), p.blue.g(), p.blue.b(), 60);
    style.visuals.selection.stroke = Stroke::new(1.0_f32, p.blue);
    ctx.set_style(style);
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

/// Query the latest GitHub Release of FEI352/crosec-fan-rs with curl.exe.
///
/// * uses the absolute curl path (a GUI-subsystem process has no console and a
///   minimal PATH),
/// * `--ssl-no-revoke` because schannel's CRL check fails behind fake-IP DNS
///   (`CRYPT_E_REVOCATION_OFFLINE`) which surfaced as "network unavailable",
/// * CREATE_NO_WINDOW so no console window flashes,
/// * retries through the WinINET system proxy when a direct request fails.
fn fetch_latest_release() -> Option<(String, String)> {
    const URL: &str = "https://api.github.com/repos/FEI352/crosec-fan-rs/releases/latest";
    let curl = if std::path::Path::new(r"C:\Windows\System32\curl.exe").is_file() {
        r"C:\Windows\System32\curl.exe".to_string()
    } else {
        "curl.exe".to_string()
    };
    let mut attempts: Vec<Vec<String>> = vec![vec![
        "-s".into(), "-m".into(), "15".into(), "--ssl-no-revoke".into(),
        "-H".into(), "User-Agent: crosec-fan-rs".into(), URL.into(),
    ]];
    if let Some(proxy) = system_proxy_server() {
        attempts.push(vec![
            "-s".into(), "-m".into(), "15".into(), "--ssl-no-revoke".into(),
            "-x".into(), format!("http://{proxy}"),
            "-H".into(), "User-Agent: crosec-fan-rs".into(), URL.into(),
        ]);
    }
    for args in attempts {
        let mut cmd = Command::new(&curl);
        cmd.args(&args);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        let Ok(out) = cmd.output() else { continue };
        if !out.status.success() {
            continue;
        }
        if let Ok(value) = serde_json::from_slice::<serde_json::Value>(&out.stdout) {
            let tag = value
                .get("tag_name")
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .trim_start_matches('v')
                .to_string();
            let url = value
                .get("html_url")
                .and_then(|u| u.as_str())
                .unwrap_or("")
                .to_string();
            if !tag.is_empty() {
                return Some((tag, url));
            }
        }
    }
    None
}

/// WinINET system proxy ("host:port") when enabled, read from the registry.
fn system_proxy_server() -> Option<String> {
    let out = Command::new("reg.exe")
        .args(["query", r"HKCU\Software\Microsoft\Windows\CurrentVersion\Internet Settings", "/v", "ProxyServer"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .find(|line| line.contains("ProxyServer"))
        .and_then(|line| line.split("REG_SZ").nth(1))
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Thin tray-only process: Win32 Shell_NotifyIconW + IPC, no egui/wgpu.
fn run_tray_only() -> eframe::Result<()> {
    if !tray::platform::try_acquire_tray_instance() {
        return Ok(());
    }
    let init_cfg = Config::load_or_create(&Config::default_path()).unwrap_or_default();
    let lang = Lang::from_str(&init_cfg.language);
    let theme_mode = ThemeMode::from_str(&init_cfg.theme);
    let pref_u8 = match theme_mode { ThemeMode::Light => 1, ThemeMode::Dark => 2, ThemeMode::System => 0 };
    memlog::set_enabled(init_cfg.mem_log_enabled);
    memlog::spawn("tray");
    let ctrl = TrayController::new(false, lang == Lang::En);
    ctrl.set_theme_pref(pref_u8);
    ctrl.set_active_mode(&init_cfg.mode);
    tray::platform::apply_win11_menu_theme(pref_u8);
    tray::platform::spawn_tray_thread(ctrl.clone(), None);
    while !ctrl.want_quit.load(Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    Ok(())
}

fn main() -> eframe::Result<()> {
    let args: Vec<String> = env::args().collect();
    let start_minimized = args.iter().any(|a| a == "--tray" || a == "--minimized");
    if start_minimized {
        // Lightweight mode: thin Win32 tray process only (no eframe, no egui, no wgpu).
        return run_tray_only();
    }

    let icon = egui::IconData {
        rgba: app_icon_rgba_128(),
        width: 128,
        height: 128,
    };

    let options = eframe::NativeOptions {
        renderer: eframe::Renderer::Glow,
        viewport: egui::ViewportBuilder::default()
            .with_title(APP_WINDOW_TITLE)
            .with_inner_size([960.0, 690.0])
            .with_min_inner_size([760.0, 520.0])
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
