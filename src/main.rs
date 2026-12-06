#[cfg(windows)]
mod win_service;

use crosec_fan::config::{Config, FanControllerState};
use crosec_fan::ec::{CrosEc, ThermalSnapshot};
use crosec_fan::ipc::{spawn_ipc_server, SharedDaemonState};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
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
    });
    spawn_ipc_server(shared.clone(), stop_flag.clone());

    let mut ctrl = FanControllerState::default();
    let mut last_written_duty: Option<Option<u8>> = None;
    let mut last_write_at = Instant::now() - Duration::from_secs(3600);
    let mut last_wall = SystemTime::now();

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
                Ok(()) => { println!("Set keyboard backlight to {pct}%."); 0 }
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
                "crosec-fan v0.2.0 — Zero-subprocess Rust ChromeOS EC Fan Controller\n\n\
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
