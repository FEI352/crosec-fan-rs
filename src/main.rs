mod config;
mod ec;
#[cfg(windows)]
mod win_service;

use config::{Config, FanControllerState};
use ec::{CrosEc, ThermalSnapshot};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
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
    let mut cfg = Config::load_or_create(&cfg_path).unwrap_or_else(|e| {
        eprintln!("[crosec-fan] config load warning: {e}, using defaults");
        Config::default()
    });
    let mut cfg_mtime = file_mtime_secs(&cfg_path);
    let mut ec_opt = CrosEc::open().ok();
    if ec_opt.is_none() {
        eprintln!("[crosec-fan] waiting for CrosEC device...");
    }

    let mut ctrl = FanControllerState::default();
    let mut last_written_duty: Option<Option<u8>> = None; // Some(Some(d))=fixed/curve, Some(None)=auto
    let mut last_write_at = Instant::now() - Duration::from_secs(3600);
    let mut last_wall = SystemTime::now();

    while !stop_flag.load(Ordering::Relaxed) {
        // Hot-reload config.toml if modified on disk
        let cur_mtime = file_mtime_secs(&cfg_path);
        if cur_mtime != cfg_mtime && cur_mtime > 0 {
            if let Ok(new_cfg) = Config::load_or_create(&cfg_path) {
                eprintln!("[crosec-fan] reloaded {}", cfg_path.display());
                cfg = new_cfg;
                cfg_mtime = cur_mtime;
                last_written_duty = None; // force re-apply on config change
            }
        }

        // Detect sleep/resume jump (> 15s wall clock delta) -> re-open handle & re-assert duty
        let now_wall = SystemTime::now();
        let resumed = force_resync.swap(false, Ordering::SeqCst)
            || now_wall
                .duration_since(last_wall)
                .map(|d| d.as_secs() > 15)
                .unwrap_or(false);
        last_wall = now_wall;
        if resumed {
            ec_opt = CrosEc::open().ok();
            last_written_duty = None;
        }

        if ec_opt.is_none() {
            ec_opt = CrosEc::open().ok();
        }

        if let Some(ref ec) = ec_opt {
            match ec.read_thermal_snapshot() {
                Ok(snap) => {
                    if let Some((target_t, max_t)) = pick_target_temp(&cfg, &snap) {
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
                                    last_write_at = Instant::now();
                                }
                                Err(e) => {
                                    eprintln!("[crosec-fan] write error: {e}, re-opening handle");
                                    ec_opt = None;
                                }
                            }
                        }
                    }
                }
                Err(e) => {
                    eprintln!("[crosec-fan] read error: {e}, re-opening handle");
                    ec_opt = None;
                }
            }
        }

        // Interruptible sleep in 250ms slices so service stop responds immediately
        let mut remaining = cfg.poll_interval_ms;
        while remaining > 0 && !stop_flag.load(Ordering::Relaxed) {
            let chunk = remaining.min(250);
            thread::sleep(Duration::from_millis(chunk));
            remaining -= chunk;
        }
    }

    // Hardware safety failsafe: ALWAYS return fan control to EC firmware on shutdown!
    if let Some(ref ec) = ec_opt {
        let _ = ec.set_fan_auto_all();
    } else if let Ok(ec) = CrosEc::open() {
        let _ = ec.set_fan_auto_all();
    }
    eprintln!("[crosec-fan] shutdown complete (EC auto fan control restored)");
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
            if let Some((t, m)) = pick_target_temp(&cfg, &snap) {
                let d = cfg.interpolate_duty(t);
                println!(
                    "Config ({}): mode={} target_temp={:.1}C max_temp={:.1}C -> curve_duty={}%",
                    cfg_path.display(),
                    cfg.mode,
                    t,
                    m,
                    d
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
                Err(e) => {
                    eprintln!("Error: {e}");
                    1
                }
            }
        }
        "auto" => match CrosEc::open().and_then(|ec| ec.set_fan_auto_all()) {
            Ok(()) => {
                println!("Restored EC firmware automatic fan control.");
                0
            }
            Err(e) => {
                eprintln!("Error: {e}");
                1
            }
        },
        "init-config" => match Config::load_or_create(&cfg_path) {
            Ok(_) => {
                println!("Config ready at {}", cfg_path.display());
                0
            }
            Err(e) => {
                eprintln!("Error: {e}");
                1
            }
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
                "crosec-fan v0.1.0 — Zero-subprocess Rust ChromeOS EC Fan Controller\n\n\
                 Usage:\n  \
                 crosec-fan status [--config <path>]       Show live EC temps, fan RPMs & curve target\n  \
                 crosec-fan duty <0-100>                   Set manual PWM fan duty for all fans\n  \
                 crosec-fan auto                           Restore EC firmware auto fan control\n  \
                 crosec-fan init-config [--config <path>]  Generate default config.toml\n  \
                 crosec-fan daemon [--config <path>]       Run headless fan curve daemon\n  \
                 crosec-fan service [--config <path>]      Run as native Windows Service (SCM)"
            );
            0
        }
    };
    std::process::exit(code);
}
