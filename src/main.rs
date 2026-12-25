#[cfg(windows)]
mod win_service;

use crosec_fan::config::{Config, FanControllerState};
use crosec_fan::ec::{CrosEc, ThermalSnapshot};
use crosec_fan::ipc::{is_kb_idle_lease_expired, spawn_ipc_server, wake_ipc_server, SharedDaemonState};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn pick_target_temp(cfg: &Config, snap: &ThermalSnapshot) -> Option<(f32, f32)> {
    if snap.sensors.is_empty() {
        return None;
    }
    let max_any = snap.sensors.iter().map(|s| s.temp_c as f32).fold(f32::NEG_INFINITY, f32::max);
    if cfg.sensors.is_empty() {
        return Some((max_any, max_any));
    }
    let mut matched_max: Option<f32> = None;
    for s in &snap.sensors {
        let low = s.name.to_ascii_lowercase();
        if cfg.sensors.iter().any(|want| low.contains(&want.to_ascii_lowercase())) {
            matched_max = Some(matched_max.map_or(s.temp_c as f32, |m| m.max(s.temp_c as f32)));
        }
    }
    Some((matched_max.unwrap_or(max_any), max_any))
}

fn file_mtime_secs(path: &Path) -> u64 {
    fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn run_daemon_loop(cfg_path: PathBuf, stop_flag: Arc<AtomicBool>, force_resync: Arc<AtomicBool>) {
    let init_cfg = Config::load_or_create(&cfg_path).unwrap_or_else(|e| {
        eprintln!("[crosec-fan] config load warning: {e}, using defaults");
        Config::default()
    });
    let mut cfg_mtime = file_mtime_secs(&cfg_path);

    let shared = Arc::new(SharedDaemonState {
        cfg_path: cfg_path.clone(),
        cfg: Mutex::new(init_cfg),
        applied_duty: Mutex::new(None),
        target_temp_c: Mutex::new(0.0),
        ec: Mutex::new(CrosEc::open().ok()),
        force_resync: force_resync.clone(),
        cached_static: Mutex::new(None),
        cached_snapshot: Mutex::new(None),
        prochot_heals: AtomicU32::new(0),
        last_prochot_heal: Mutex::new(String::new()),
        kb_idle_dimmed: AtomicBool::new(false),
        kb_idle_lease_until: Mutex::new(None),
    });
    spawn_ipc_server(shared.clone(), stop_flag.clone());

    let mut ctrl = FanControllerState::default();
    let mut last_written_duty: Option<Option<u8>> = None;
    let mut last_write_at = Instant::now() - Duration::from_secs(3600);
    let mut last_prochot_check = Instant::now() - Duration::from_secs(3600);
    let mut last_prochot_heal_at = Instant::now() - Duration::from_secs(3600);
    let mut last_wall = SystemTime::now();
    let mut first_kb_sync = true;

    while !stop_flag.load(Ordering::Relaxed) {
        let cur_mtime = file_mtime_secs(&cfg_path);
        if cur_mtime != cfg_mtime && cur_mtime > 0 {
            if let Ok(new_cfg) = Config::load_or_create(&cfg_path) {
                *shared.cfg.lock().unwrap() = new_cfg;
                cfg_mtime = cur_mtime;
                last_written_duty = None;
            }
        }

        let now_wall = SystemTime::now();
        let resync_requested = force_resync.swap(false, Ordering::SeqCst);
        let sleep_resumed = now_wall
            .duration_since(last_wall)
            .map(|d| d.as_secs() > 15)
            .unwrap_or(false);
        last_wall = now_wall;

        if resync_requested || sleep_resumed {
            if sleep_resumed {
                *shared.ec.lock().unwrap() = CrosEc::open().ok();
            }
            ctrl = FanControllerState::default();
            last_written_duty = None;
        }

        let cfg = shared.cfg.lock().unwrap().clone();
        {
            let mut ec_guard = shared.ec.lock().unwrap();
            if ec_guard.is_none() {
                *ec_guard = CrosEc::open().ok();
            }
            if let Some(ref ec) = *ec_guard {
                match ec.read_thermal_snapshot() {
                    Ok(snap) => {
                        if let Some((target_t, max_t)) = pick_target_temp(&cfg, &snap) {
                            *shared.target_temp_c.lock().unwrap() = target_t;
                            let desired = ctrl.compute_next_duty(&cfg, target_t, max_t);
                            let need_write = last_written_duty != Some(desired)
                                || last_write_at.elapsed().as_secs() >= cfg.keepalive_sec;
                            if need_write {
                                let res = match desired {
                                    Some(d) => ec.set_fan_duty_all(d),
                                    None => ec.set_fan_auto_all(),
                                };
                                match res {
                                    Ok(()) => {
                                        last_written_duty = Some(desired);
                                        *shared.applied_duty.lock().unwrap() = desired;
                                        last_write_at = Instant::now();
                                    }
                                    Err(e) => {
                                        eprintln!("[crosec-fan] write error: {e}, re-opening handle");
                                        *ec_guard = None;
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => {
                        eprintln!("[crosec-fan] read error: {e}, re-opening handle");
                        *ec_guard = None;
                    }
                }

                // 1) Persistent Keyboard Backlight Lock + 30s Idle-Dim Liveness Lease Failsafe:
                //    Syncs both croskblight.sys & EC across boot/wake; yields while GUI holds a fresh
                //    `kb_idle_dimmed` lease, and auto-recovers within 30s if GUI crashes or is killed.
                if let Some(ref ec) = *ec_guard {
                    let mut is_idle_dimmed = shared.kb_idle_dimmed.load(Ordering::Acquire);
                    let mut lease_expired = false;
                    if is_idle_dimmed {
                        let lease_until = *shared.kb_idle_lease_until.lock().unwrap();
                        if is_kb_idle_lease_expired(is_idle_dimmed, lease_until, Instant::now()) {
                            shared.kb_idle_dimmed.store(false, Ordering::SeqCst);
                            *shared.kb_idle_lease_until.lock().unwrap() = None;
                            if let Ok(mut cs) = shared.cached_snapshot.lock() { *cs = None; }
                            is_idle_dimmed = false;
                            lease_expired = true;
                        }
                    }

                    if lease_expired {
                        if let Some(want_kb) = cfg.keyboard_backlight {
                            let _ = ec.set_keyboard_backlight(want_kb);
                        }
                    } else if cfg.keyboard_backlight_lock && !is_idle_dimmed {
                        if let Some(want_kb) = cfg.keyboard_backlight {
                            let cur_kb = ec.get_keyboard_backlight();
                            if first_kb_sync || resync_requested || sleep_resumed || cur_kb != Some(want_kb) {
                                let _ = ec.set_keyboard_backlight(want_kb);
                            }
                        }
                    } else if is_idle_dimmed && sleep_resumed {
                        // System resumed while intentionally idle-dimmed with active lease: keep dark until input wakes it
                        if ec.get_keyboard_backlight() != Some(0) {
                            let _ = ec.set_keyboard_backlight(0);
                        }
                    }
                    first_kb_sync = false;

                    // 2) Chrome EC 150mA USB-C PD input-current collapse & EC_PROCHOT_IN_L Auto-Guard (every 4s + wake)
                    if cfg.prochot_guard_enabled
                        && (resync_requested || sleep_resumed || last_prochot_check.elapsed().as_secs() >= 4)
                    {
                        last_prochot_check = Instant::now();
                        let pwr = ec.read_charger_power_info();
                        let collapsed = pwr.supported
                            && pwr.ac
                            && pwr.input_current_ma > 0
                            && (pwr.input_current_ma as u32) < cfg.prochot_min_input_ma
                            && (pwr.pd_current_max_ma >= 1500 || pwr.prochot_asserted == Some(true));
                        if collapsed && last_prochot_heal_at.elapsed().as_secs() >= 10 {
                            let target_ma = if pwr.pd_current_max_ma >= 1500 {
                                (pwr.pd_current_max_ma as u32)
                                    .saturating_sub(150)
                                    .min(cfg.prochot_restore_ma)
                                    .max(1500)
                            } else {
                                cfg.prochot_restore_ma
                            };
                            if ec.set_input_current_limit(target_ma).is_ok() {
                                last_prochot_heal_at = Instant::now();
                                shared.prochot_heals.fetch_add(1, Ordering::Relaxed);
                                let msg = format!("Auto-healed {}mA -> {}mA", pwr.input_current_ma, target_ma);
                                *shared.last_prochot_heal.lock().unwrap() = msg.clone();
                                eprintln!("[crosec-fan] PROCHOT guard: {msg}");
                            }
                        }
                    }
                }
            }
        }

        // Responsive sleep: wakes up within 120ms if GUI sends a mode/curve change!
        let mut remaining = cfg.poll_interval_ms;
        while remaining > 0 && !stop_flag.load(Ordering::Relaxed) && !force_resync.load(Ordering::Relaxed) {
            let chunk = remaining.min(120);
            thread::sleep(Duration::from_millis(chunk));
            remaining -= chunk;
        }
    }

    wake_ipc_server();

    // Hardware safety failsafe: ALWAYS return fan control to EC firmware on shutdown
    let mut ec_guard = shared.ec.lock().unwrap();
    if let Some(ref ec) = *ec_guard {
        let _ = ec.set_fan_auto_all();
    } else if let Ok(ec) = CrosEc::open() {
        let _ = ec.set_fan_auto_all();
    }
    *ec_guard = None;
}

fn cmd_status(cfg_path: &Path) -> i32 {
    let cfg = Config::load_or_create(cfg_path).unwrap_or_default();
    let ec = match CrosEc::open() {
        Ok(e) => e,
        Err(e) => {
            eprintln!("Error: {e}");
            return 1;
        }
    };
    if let Ok((ro, rw)) = ec.get_version_strings() {
        println!("EC Version : RO={ro} | RW={rw}");
    }
    if let Ok(ci) = ec.get_chip_info() {
        println!("EC Chip    : {} {} ({})", ci.vendor, ci.name, ci.revision);
    }
    match ec.read_thermal_snapshot() {
        Ok(snap) => {
            println!("Sensors ({}):", snap.sensors.len());
            for s in &snap.sensors {
                println!("  [{:02}] {:<20} {:>3} C ({} K)", s.index, s.name, s.temp_c, s.temp_k);
            }
            println!("Fans ({}):", snap.fans.len());
            for f in &snap.fans {
                if f.stalled {
                    println!("  Fan {}: STALLED", f.index);
                } else {
                    println!("  Fan {}: {} RPM", f.index, f.rpm.unwrap_or(0));
                }
            }
            if let Some(kb) = ec.get_keyboard_backlight() {
                println!("KB Light   : {kb}%");
            }
            if let Some(drv_kb) = crosec_fan::hid_kb::croskblight_get() {
                println!("KB Driver  : {drv_kb}%");
            }
            if let Ok(b) = ec.read_battery_info() {
                let st = if b.charging { "Charging" } else if b.discharging { "Discharging" } else { "Idle" };
                println!(
                    "Battery    : {:.1}% ({}/{} mAh, Health {:.1}%, {} mV, {} mA, {:+.2} W, {} cycles, {})",
                    b.charge_pct, b.remaining_mah, b.last_full_mah, b.health_pct,
                    b.voltage_mv, b.current_ma, b.power_w, b.cycle_count, st
                );
            }
            let cc = ec.get_charge_control();
            if cc.supported {
                println!("ChargeCtrl : mode={} sustain={}..{}%", cc.mode, cc.lower_soc, cc.upper_soc);
            }
            let pwr = ec.read_charger_power_info();
            if pwr.supported {
                let ph = match pwr.prochot_asserted {
                    Some(true) => "ASSERTED(LOW)",
                    Some(false) => "Normal(High)",
                    None => "N/A",
                };
                println!(
                    "Power/PD   : AC={} input={} mA | PD max={} mV / {} mA ({:.1} W) | PROCHOT={}",
                    pwr.ac, pwr.input_current_ma, pwr.pd_voltage_mv, pwr.pd_current_max_ma,
                    (pwr.pd_voltage_mv as f32 * pwr.pd_current_max_ma as f32) / 1_000_000.0, ph
                );
            }
            if let Some((t, m)) = pick_target_temp(&cfg, &snap) {
                let d = cfg.interpolate_duty(t);
                println!(
                    "Config ({}): mode={} profile={} target_temp={:.1}C max_temp={:.1}C -> curve_duty={}%",
                    cfg_path.display(), cfg.mode, cfg.active_profile, t, m, d
                );
            }
            0
        }
        Err(e) => {
            eprintln!("Error reading thermal snapshot: {e}");
            1
        }
    }
}

fn parse_config_arg(args: &[String]) -> PathBuf {
    for w in args.windows(2) {
        if w[0] == "--config" || w[0] == "-c" {
            return PathBuf::from(&w[1]);
        }
    }
    Config::default_path()
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("status");
    let cfg_path = parse_config_arg(&args);

    let code = match cmd {
        "status" => cmd_status(&cfg_path),
        "duty" => {
            let pct: u8 = match args.get(2).and_then(|s| s.parse().ok()) {
                Some(v) if v <= 100 => v,
                _ => {
                    eprintln!("Usage: crosec-fan duty <0-100>");
                    std::process::exit(2);
                }
            };
            match CrosEc::open().and_then(|ec| ec.set_fan_duty_all(pct)) {
                Ok(()) => {
                    println!("Set all fans duty to {pct}% via direct CrosEC IOCTL.");
                    0
                }
                Err(e) => { eprintln!("Error: {e}"); 1 }
            }
        }
        "kblight" => {
            let pct: u8 = match args.get(2).and_then(|s| s.parse().ok()) {
                Some(v) if v <= 100 => v,
                _ => {
                    eprintln!("Usage: crosec-fan kblight <0-100>");
                    std::process::exit(2);
                }
            };
            match CrosEc::open().and_then(|ec| ec.set_keyboard_backlight(pct)) {
                Ok(()) => {
                    if let Ok(mut c) = Config::load_or_create(&cfg_path) {
                        c.keyboard_backlight = Some(pct);
                        c.keyboard_backlight_lock = true;
                        let _ = c.save(&cfg_path);
                    }
                    println!("Set keyboard backlight to {pct}% (locked in config).");
                    0
                }
                Err(e) => { eprintln!("Error: {e}"); 1 }
            }
        }
        "heal-prochot" => {
            let req_ma: Option<u32> = args.get(2).and_then(|s| s.parse().ok());
            match CrosEc::open().and_then(|ec| {
                let before = ec.read_charger_power_info();
                let ma = req_ma.unwrap_or_else(|| {
                    if before.pd_current_max_ma >= 1500 {
                        (before.pd_current_max_ma as u32).saturating_sub(150).min(2850).max(1500)
                    } else {
                        2850
                    }
                });
                ec.set_input_current_limit(ma)?;
                let after = ec.read_charger_power_info();
                Ok((before.input_current_ma, ma, after.input_current_ma, after.prochot_asserted))
            }) {
                Ok((b, req, a, ph)) => {
                    println!("Input current limit: {b} mA -> {a} mA (requested {req} mA) | PROCHOT={ph:?}");
                    0
                }
                Err(e) => { eprintln!("Error: {e}"); 1 }
            }
        }
        "auto" => match CrosEc::open().and_then(|ec| ec.set_fan_auto_all()) {
            Ok(()) => { println!("Restored EC firmware automatic fan control."); 0 }
            Err(e) => { eprintln!("Error: {e}"); 1 }
        },
        "init-config" => match Config::load_or_create(&cfg_path) {
            Ok(_) => { println!("Config ready at {}", cfg_path.display()); 0 }
            Err(e) => { eprintln!("Error: {e}"); 1 }
        },
        "daemon" => {
            let stop = Arc::new(AtomicBool::new(false));
            let resync = Arc::new(AtomicBool::new(false));
            run_daemon_loop(cfg_path, stop, resync);
            0
        }
        #[cfg(windows)]
        "service" => {
            if let Err(e) = win_service::run_windows_service(cfg_path) {
                eprintln!("Windows Service failed: {e}");
                1
            } else {
                0
            }
        }
        _ => {
            println!(
                "crosec-fan v0.2.10 — Zero-subprocess Rust ChromeOS EC Fan Controller\n\n\
                 Usage:\n  \
                 crosec-fan status [--config <path>]       Show live EC temps, fan RPMs, battery & curve\n  \
                 crosec-fan duty <0-100>                   Set manual PWM fan duty\n  \
                 crosec-fan auto                           Restore EC firmware auto fan control\n  \
                 crosec-fan kblight <0-100>                Set keyboard backlight brightness\n  \
                 crosec-fan init-config [--config <path>]  Generate default config.toml\n  \
                 crosec-fan daemon [--config <path>]       Run headless daemon + IPC server\n  \
                 crosec-fan service [--config <path>]      Run as native Windows Service (SCM)"
            );
            0
        }
    };
    std::process::exit(code);
}
