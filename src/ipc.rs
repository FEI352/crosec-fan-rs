use crate::config::Config;
use crate::ec::{BatteryInfo, ChargeControlState, ChargerPowerInfo, ChipInfo, CrosEc, FanReading, TempSensorReading};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const IPC_ADDR: &str = "127.0.0.1:19804";
pub const KB_IDLE_LEASE_SECS: u64 = 30;

/// Returns `true` when daemon `kb_idle_dimmed` is active and its 30s GUI liveness lease has expired
/// (or is missing), signaling the daemon to automatically unlock & restore keyboard backlight.
pub fn is_kb_idle_lease_expired(dimmed: bool, lease_until: Option<Instant>, now: Instant) -> bool {
    if !dimmed {
        return false;
    }
    match lease_until {
        Some(until) => now >= until,
        None => true,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct TelemetrySnapshot {
    pub connected: bool,
    pub ec_ro_version: String,
    pub ec_rw_version: String,
    pub chip: ChipInfo,
    pub sensors: Vec<TempSensorReading>,
    pub fans: Vec<FanReading>,
    pub target_temp_c: f32,
    pub applied_duty: Option<u8>,
    pub mode: String,
    pub active_profile: String,
    pub kblight_pct: Option<u8>,
    pub battery: Option<BatteryInfo>,
    pub charge_control: ChargeControlState,
    #[serde(default)]
    pub charger_power: ChargerPowerInfo,
    #[serde(default)]
    pub prochot_heals: u32,
    #[serde(default)]
    pub last_prochot_heal: String,
    #[serde(default)]
    pub kb_locked: bool,
    #[serde(default)]
    pub kb_target: Option<u8>,
    #[serde(default)]
    pub kb_idle_sec: u32,
    #[serde(default)]
    pub kb_idle_dimmed: bool,
}

fn default_true() -> bool { true }

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum IpcRequest {
    Snapshot { token: String },
    GetConfig { token: String },
    SaveConfig { token: String, config: Config },
    SetMode { token: String, mode: String, fixed_duty: Option<u8>, profile: Option<String> },
    SetKbLight { token: String, percent: u8, #[serde(default = "default_true")] lock: bool },
    SetKbIdleDim { token: String, idle_sec: u32 },
    SetKbEphemeral {
        token: String,
        percent: u8,
        dimmed: bool,
        #[serde(default = "default_true")]
        sync_driver: bool,
    },
    KbIdleHeartbeat { token: String },
    SetChargeControl { token: String, mode: String, lower: i8, upper: i8 },
    SetChargeCurrentLimit { token: String, ma: u32 },
    HealProchot { token: String, target_ma: Option<u32> },
    SetProchotGuard { token: String, enabled: bool },
    RunDiag { token: String, kind: String },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct IpcResponse {
    pub ok: bool,
    #[serde(default)]
    pub error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub snapshot: Option<TelemetrySnapshot>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub config: Option<Config>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
}

impl IpcResponse {
    pub fn err(msg: impl Into<String>) -> Self {
        Self { ok: false, error: msg.into(), snapshot: None, config: None, text: None }
    }
}

pub fn token_path() -> PathBuf {
    Config::data_dir().join("ipc.token")
}

pub fn ensure_token() -> String {
    let p = token_path();
    if let Ok(s) = fs::read_to_string(&p) {
        let t = s.trim().to_string();
        if t.len() >= 16 {
            return t;
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tok = format!("{:032x}{:08x}", nanos ^ 0x5A3C_9E1F_8172_6354u128, std::process::id());
    if let Some(dir) = p.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let _ = fs::write(&p, &tok);
    tok
}

pub fn read_token() -> String {
    fs::read_to_string(token_path())
        .map(|s| s.trim().to_string())
        .unwrap_or_default()
}

pub struct SharedDaemonState {
    pub cfg_path: PathBuf,
    pub cfg: Mutex<Config>,
    pub applied_duty: Mutex<Option<u8>>,
    pub target_temp_c: Mutex<f32>,
    pub ec: Mutex<Option<CrosEc>>,
    pub force_resync: Arc<AtomicBool>,
    pub cached_static: Mutex<Option<(String, String, ChipInfo)>>,
    pub cached_snapshot: Mutex<Option<(std::time::Instant, TelemetrySnapshot)>>,
    pub prochot_heals: AtomicU32,
    pub last_prochot_heal: Mutex<String>,
    pub kb_idle_dimmed: AtomicBool,
    pub kb_idle_lease_until: Mutex<Option<Instant>>,
}

impl SharedDaemonState {
    fn with_ec<F, R>(&self, mut f: F) -> Result<R, String>
    where
        F: FnMut(&CrosEc) -> Result<R, String>,
    {
        let mut guard = self.ec.lock().unwrap();
        if guard.is_none() {
            *guard = CrosEc::open().ok();
        }
        if let Some(ref ec) = *guard {
            match f(ec) {
                Ok(v) => Ok(v),
                Err(e) => {
                    // Retry once with fresh handle on transient IOCTL error
                    *guard = CrosEc::open().ok();
                    if let Some(ref ec2) = *guard {
                        f(ec2)
                    } else {
                        Err(e)
                    }
                }
            }
        } else {
            Err("CrosEC device unavailable".into())
        }
    }

    pub fn build_snapshot(&self) -> TelemetrySnapshot {
        let cfg = self.cfg.lock().unwrap().clone();
        let applied_duty = *self.applied_duty.lock().unwrap();
        let target_temp_c = *self.target_temp_c.lock().unwrap();

        let mut snap = TelemetrySnapshot {
            connected: false,
            mode: cfg.mode.clone(),
            active_profile: cfg.active_profile.clone(),
            applied_duty,
            target_temp_c,
            prochot_heals: self.prochot_heals.load(Ordering::Relaxed),
            last_prochot_heal: self.last_prochot_heal.lock().unwrap().clone(),
            kb_locked: cfg.keyboard_backlight_lock,
            kb_target: cfg.keyboard_backlight,
            kb_idle_sec: cfg.keyboard_backlight_idle_sec,
            kb_idle_dimmed: self.kb_idle_dimmed.load(Ordering::Acquire),
            ..Default::default()
        };

        let cached_info = self.cached_static.lock().unwrap().clone();
        let _ = self.with_ec(|ec| {
            snap.connected = true;
            if let Some((ref ro, ref rw, ref ci)) = cached_info {
                snap.ec_ro_version = ro.clone();
                snap.ec_rw_version = rw.clone();
                snap.chip = ci.clone();
            } else {
                let (ro, rw) = ec.get_version_strings().unwrap_or_default();
                let ci = ec.get_chip_info().unwrap_or_default();
                if !ro.is_empty() || !ci.name.is_empty() {
                    *self.cached_static.lock().unwrap() = Some((ro.clone(), rw.clone(), ci.clone()));
                }
                snap.ec_ro_version = ro;
                snap.ec_rw_version = rw;
                snap.chip = ci;
            }
            if let Ok(th) = ec.read_thermal_snapshot() {
                snap.sensors = th.sensors;
                snap.fans = th.fans;
            }
            snap.kblight_pct = ec.get_keyboard_backlight();
            snap.battery = ec.read_battery_info().ok();
            snap.charge_control = ec.get_charge_control();
            snap.charger_power = ec.read_charger_power_info();
            Ok(())
        });

        snap
    }

    fn run_diag(&self, kind: &str) -> Result<String, String> {
        // Pure native zero-subprocess EC diagnostics first!
        match kind {
            "EC Chip & Version" => {
                let snap = self.build_snapshot();
                return Ok(format!(
                    "RO Version : {}\nRW Version : {}\nChip Vendor: {}\nChip Name  : {}\nChip Rev   : {}\n",
                    snap.ec_ro_version, snap.ec_rw_version, snap.chip.vendor, snap.chip.name, snap.chip.revision
                ));
            }
            "Temperature Sensors" => {
                let snap = self.build_snapshot();
                let mut out = String::from("IDX  SENSOR                TEMP (C)   TEMP (K)\n");
                for s in &snap.sensors {
                    out.push_str(&format!("[{:02}] {:<20} {:>5} C    {:>5} K\n", s.index, s.name, s.temp_c, s.temp_k));
                }
                out.push_str("\nFANS:\n");
                for f in &snap.fans {
                    if f.stalled {
                        out.push_str(&format!("  Fan {}: STALLED\n", f.index));
                    } else {
                        out.push_str(&format!("  Fan {}: {} RPM\n", f.index, f.rpm.unwrap_or(0)));
                    }
                }
                return Ok(out);
            }
            "Battery Information" => {
                let snap = self.build_snapshot();
                if let Some(b) = snap.battery {
                    return Ok(format!(
                        "Present       : {}\nAC Connected  : {}\nStatus        : {}\nCharge        : {:.1}% ({} / {} mAh)\nDesign Cap    : {} mAh (Health {:.1}%)\nVoltage       : {} mV (Design {} mV)\nCurrent       : {} mA ({:+.2} W)\nCycle Count   : {}\nOEM / Model   : {} / {}\nSerial / Chem : {} / {}\nFlags         : 0x{:02X}\nCharge Ctrl   : mode={} sustain={}..{}%\n",
                        b.present,
                        b.ac_present,
                        if b.charging { "Charging" } else if b.discharging { "Discharging" } else { "Idle / Full" },
                        b.charge_pct, b.remaining_mah, b.last_full_mah,
                        b.design_cap_mah, b.health_pct,
                        b.voltage_mv, b.design_voltage_mv,
                        b.current_ma, b.power_w,
                        b.cycle_count,
                        b.manufacturer, b.model,
                        b.serial, b.chemistry,
                        b.flags,
                        snap.charge_control.mode, snap.charge_control.lower_soc, snap.charge_control.upper_soc
                    ) + &format!(
                        "USB-C Input   : {} mA (PD max {} mV / {} mA / {:.1} W)\nEC_PROCHOT_IN : {}\nPROCHOT Guard : heals={} {}\n",
                        snap.charger_power.input_current_ma,
                        snap.charger_power.pd_voltage_mv,
                        snap.charger_power.pd_current_max_ma,
                        (snap.charger_power.pd_voltage_mv as f32 * snap.charger_power.pd_current_max_ma as f32) / 1_000_000.0,
                        match snap.charger_power.prochot_asserted {
                            Some(true) => "ASSERTED (LOW - Throttling!)",
                            Some(false) => "Normal (High)",
                            None => "N/A",
                        },
                        snap.prochot_heals,
                        if snap.last_prochot_heal.is_empty() { String::new() } else { format!("({})", snap.last_prochot_heal) }
                    ));
                }
                return Err("Battery memmap unavailable".into());
            }
            _ => {}
        }

        // On-demand single-shot CLI tools (ONLY invoked when user clicks Refresh in Diagnostics!)
        #[cfg(windows)]
        let (bin, args): (&str, &[&str]) = match kind {
            "EC Console Log" => (r"C:\Program Files\crosec\ectool.exe", &["console"]),
            "Boot Timestamps" => (r"C:\Program Files\crosec\cbmem.exe", &["-t"]),
            "Coreboot Log" => (r"C:\Program Files\crosec\cbmem.exe", &["-c1"]),
            "SPI Flash Info" => (r"C:\Program Files\crosec\ectool.exe", &["flashspiinfo"]),
            "EC Protocol Info" => (r"C:\Program Files\crosec\ectool.exe", &["protoinfo"]),
            "Power Delivery Log" => (r"C:\Program Files\crosec\ectool.exe", &["pdlog"]),
            _ => return Err(format!("Unknown diagnostic kind: {kind}")),
        };
        #[cfg(not(windows))]
        let (bin, args): (&str, &[&str]) = match kind {
            "EC Console Log" => ("ectool", &["console"]),
            "Boot Timestamps" => ("cbmem", &["-t"]),
            "Coreboot Log" => ("cbmem", &["-c1"]),
            "SPI Flash Info" => ("ectool", &["flashspiinfo"]),
            "EC Protocol Info" => ("ectool", &["protoinfo"]),
            "Power Delivery Log" => ("ectool", &["pdlog"]),
            _ => return Err(format!("Unknown diagnostic kind: {kind}")),
        };

        let mut cmd = Command::new(bin);
        cmd.args(args);
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let out = cmd.output().map_err(|e| format!("Failed to run {bin}: {e}"))?;
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        if text.trim().is_empty() {
            text = String::from_utf8_lossy(&out.stderr).into_owned();
        }
        if text.len() > 64 * 1024 {
            text.truncate(64 * 1024);
            text.push_str("\n... [truncated]");
        }
        Ok(text)
    }

    fn handle_request(&self, req: IpcRequest, expected_token: &str) -> IpcResponse {
        let req_tok = match &req {
            IpcRequest::Snapshot { token }
            | IpcRequest::GetConfig { token }
            | IpcRequest::SaveConfig { token, .. }
            | IpcRequest::SetMode { token, .. }
            | IpcRequest::SetKbLight { token, .. }
            | IpcRequest::SetKbIdleDim { token, .. }
            | IpcRequest::SetKbEphemeral { token, .. }
            | IpcRequest::KbIdleHeartbeat { token }
            | IpcRequest::SetChargeControl { token, .. }
            | IpcRequest::SetChargeCurrentLimit { token, .. }
            | IpcRequest::HealProchot { token, .. }
            | IpcRequest::SetProchotGuard { token, .. }
            | IpcRequest::RunDiag { token, .. } => token.as_str(),
        };
        if req_tok != expected_token {
            return IpcResponse::err("unauthorized ipc token");
        }

        match req {
            IpcRequest::Snapshot { .. } => {
                // Serve warm (<1200ms) snapshot directly from RAM (<1ms IPC latency, zero EC contention)
                if let Ok(guard) = self.cached_snapshot.lock() {
                    if let Some((ts, ref snap)) = *guard {
                        if ts.elapsed() < Duration::from_millis(1200) {
                            return IpcResponse {
                                ok: true,
                                error: String::new(),
                                snapshot: Some(snap.clone()),
                                config: None,
                                text: None,
                            };
                        }
                    }
                }
                let snap = self.build_snapshot();
                if let Ok(mut guard) = self.cached_snapshot.lock() {
                    *guard = Some((std::time::Instant::now(), snap.clone()));
                }
                IpcResponse {
                    ok: true,
                    error: String::new(),
                    snapshot: Some(snap),
                    config: None,
                    text: None,
                }
            }
            IpcRequest::GetConfig { .. } => IpcResponse {
                ok: true,
                error: String::new(),
                snapshot: None,
                config: Some(self.cfg.lock().unwrap().clone()),
                text: None,
            },
            IpcRequest::SaveConfig { mut config, .. } => {
                config.normalize();
                if let Err(e) = config.save(&self.cfg_path) {
                    return IpcResponse::err(e);
                }
                *self.cfg.lock().unwrap() = config.clone();
                self.force_resync.store(true, Ordering::SeqCst);
                if let Ok(mut cs) = self.cached_snapshot.lock() { *cs = None; }
                IpcResponse { ok: true, error: String::new(), snapshot: None, config: Some(config), text: None }
            }
            IpcRequest::SetMode { mode, fixed_duty, profile, .. } => {
                let mut cfg = self.cfg.lock().unwrap();
                cfg.mode = mode;
                if let Some(d) = fixed_duty {
                    cfg.fixed_duty = d.min(100);
                }
                if let Some(p) = profile {
                    cfg.select_profile(&p);
                }
                if let Err(e) = cfg.save(&self.cfg_path) {
                    return IpcResponse::err(e);
                }
                let out_cfg = cfg.clone();
                drop(cfg);
                self.force_resync.store(true, Ordering::SeqCst);
                if let Ok(mut cs) = self.cached_snapshot.lock() { *cs = None; }
                IpcResponse { ok: true, error: String::new(), snapshot: None, config: Some(out_cfg), text: None }
            }
            IpcRequest::SetKbLight { percent, lock, .. } => {
                let pct = percent.min(100);
                // Update in-memory target BEFORE clearing `kb_idle_dimmed` & writing hardware so the
                // daemon loop can never race and re-assert the old brightness value.
                let (prev_kb, prev_lock) = {
                    let mut cfg = self.cfg.lock().unwrap();
                    let prev = (cfg.keyboard_backlight, cfg.keyboard_backlight_lock);
                    cfg.keyboard_backlight = Some(pct);
                    cfg.keyboard_backlight_lock = lock;
                    prev
                };
                let prev_dimmed = self.kb_idle_dimmed.swap(false, Ordering::SeqCst);
                let prev_lease = self.kb_idle_lease_until.lock().unwrap().take();

                match self.with_ec(|ec| ec.set_keyboard_backlight(pct).map_err(|e| e.0)) {
                    Ok(()) => {
                        let out_cfg = {
                            let cfg = self.cfg.lock().unwrap();
                            let _ = cfg.save(&self.cfg_path);
                            cfg.clone()
                        };
                        if let Ok(mut cs) = self.cached_snapshot.lock() { *cs = None; }
                        IpcResponse { ok: true, error: String::new(), snapshot: None, config: Some(out_cfg), text: None }
                    }
                    Err(e) => {
                        {
                            let mut cfg = self.cfg.lock().unwrap();
                            cfg.keyboard_backlight = prev_kb;
                            cfg.keyboard_backlight_lock = prev_lock;
                        }
                        if prev_dimmed {
                            *self.kb_idle_lease_until.lock().unwrap() = prev_lease;
                            self.kb_idle_dimmed.store(true, Ordering::SeqCst);
                        }
                        IpcResponse::err(e)
                    }
                }
            }
            IpcRequest::SetKbIdleDim { idle_sec, .. } => {
                let clamped = idle_sec.min(3600);
                let (want_kb, out_cfg) = {
                    let mut cfg = self.cfg.lock().unwrap();
                    cfg.keyboard_backlight_idle_sec = clamped;
                    if let Err(e) = cfg.save(&self.cfg_path) {
                        return IpcResponse::err(e);
                    }
                    (cfg.keyboard_backlight, cfg.clone())
                };
                if clamped == 0 {
                    *self.kb_idle_lease_until.lock().unwrap() = None;
                    let was_dimmed = self.kb_idle_dimmed.swap(false, Ordering::SeqCst);
                    if was_dimmed {
                        if let Some(pct) = want_kb {
                            let _ = self.with_ec(|ec| ec.set_keyboard_backlight(pct).map_err(|e| e.0));
                        }
                    }
                }
                if let Ok(mut cs) = self.cached_snapshot.lock() { *cs = None; }
                IpcResponse { ok: true, error: String::new(), snapshot: None, config: Some(out_cfg), text: None }
            }
            IpcRequest::SetKbEphemeral { percent, dimmed, sync_driver, .. } => {
                let pct = percent.min(100);
                let prev_dimmed = self.kb_idle_dimmed.load(Ordering::Acquire);
                let prev_lease = *self.kb_idle_lease_until.lock().unwrap();
                // Arm lease + `kb_idle_dimmed = true` BEFORE writing when dimming so daemon lock never races
                // and never sees a missing lease.
                if dimmed {
                    *self.kb_idle_lease_until.lock().unwrap() =
                        Some(Instant::now() + Duration::from_secs(KB_IDLE_LEASE_SECS));
                    self.kb_idle_dimmed.store(true, Ordering::SeqCst);
                }
                let res = self.with_ec(|ec| {
                    let wr = if sync_driver {
                        ec.set_keyboard_backlight(pct)
                    } else {
                        ec.set_keyboard_backlight_direct_ec(pct)
                    };
                    wr.map_err(|e| e.0)
                });
                match res {
                    Ok(()) => {
                        if dimmed {
                            *self.kb_idle_lease_until.lock().unwrap() =
                                Some(Instant::now() + Duration::from_secs(KB_IDLE_LEASE_SECS));
                        } else {
                            // Clear AFTER writing when restoring so daemon lock resumes cleanly.
                            self.kb_idle_dimmed.store(false, Ordering::SeqCst);
                            *self.kb_idle_lease_until.lock().unwrap() = None;
                        }
                        if let Ok(mut cs) = self.cached_snapshot.lock() { *cs = None; }
                        IpcResponse { ok: true, error: String::new(), snapshot: None, config: None, text: None }
                    }
                    Err(e) => {
                        if dimmed && !prev_dimmed {
                            self.kb_idle_dimmed.store(false, Ordering::SeqCst);
                            *self.kb_idle_lease_until.lock().unwrap() = prev_lease;
                        }
                        if let Ok(mut cs) = self.cached_snapshot.lock() { *cs = None; }
                        IpcResponse::err(e)
                    }
                }
            }
            IpcRequest::KbIdleHeartbeat { .. } => {
                // Zero EC/HID I/O: only refreshes the 30s liveness lease while dimmed.
                if self.kb_idle_dimmed.load(Ordering::Acquire) {
                    *self.kb_idle_lease_until.lock().unwrap() =
                        Some(Instant::now() + Duration::from_secs(KB_IDLE_LEASE_SECS));
                }
                IpcResponse { ok: true, error: String::new(), snapshot: None, config: None, text: None }
            }
            IpcRequest::SetChargeControl { mode, lower, upper, .. } => {
                match self.with_ec(|ec| ec.set_charge_control(&mode, lower, upper).map_err(|e| e.0)) {
                    Ok(()) => IpcResponse { ok: true, error: String::new(), snapshot: None, config: None, text: None },
                    Err(e) => IpcResponse::err(e),
                }
            }
            IpcRequest::SetChargeCurrentLimit { ma, .. } => {
                match self.with_ec(|ec| ec.set_charge_current_limit(ma).map_err(|e| e.0)) {
                    Ok(()) => IpcResponse { ok: true, error: String::new(), snapshot: None, config: None, text: None },
                    Err(e) => IpcResponse::err(e),
                }
            }
            IpcRequest::HealProchot { target_ma, .. } => {
                let cfg_restore = self.cfg.lock().unwrap().prochot_restore_ma;
                let res = self.with_ec(|ec| {
                    let pwr = ec.read_charger_power_info();
                    let ma = target_ma.unwrap_or_else(|| {
                        if pwr.pd_current_max_ma >= 1500 {
                            (pwr.pd_current_max_ma as u32).saturating_sub(150).min(cfg_restore).max(1500)
                        } else {
                            cfg_restore
                        }
                    });
                    ec.set_input_current_limit(ma).map_err(|e| e.0)?;
                    let after = ec.read_charger_power_info();
                    Ok((pwr.input_current_ma, ma, after.input_current_ma, after.prochot_asserted))
                });
                match res {
                    Ok((before_ma, req_ma, after_ma, prochot)) => {
                        self.prochot_heals.fetch_add(1, Ordering::Relaxed);
                if let Ok(mut cs) = self.cached_snapshot.lock() { *cs = None; }
                        let msg = format!("{before_ma}mA -> {after_ma}mA (req {req_ma}mA)");
                        *self.last_prochot_heal.lock().unwrap() = msg.clone();
                        let st = match prochot {
                            Some(false) => "PROCHOT released",
                            Some(true) => "PROCHOT still asserted",
                            None => "ok",
                        };
                        IpcResponse { ok: true, error: String::new(), snapshot: None, config: None, text: Some(format!("{msg} · {st}")) }
                    }
                    Err(e) => IpcResponse::err(e),
                }
            }
            IpcRequest::SetProchotGuard { enabled, .. } => {
                let mut cfg = self.cfg.lock().unwrap();
                cfg.prochot_guard_enabled = enabled;
                if let Err(e) = cfg.save(&self.cfg_path) {
                    return IpcResponse::err(e);
                }
                let out_cfg = cfg.clone();
                drop(cfg);
                self.force_resync.store(true, Ordering::SeqCst);
                if let Ok(mut cs) = self.cached_snapshot.lock() { *cs = None; }
                IpcResponse { ok: true, error: String::new(), snapshot: None, config: Some(out_cfg), text: None }
            }
            IpcRequest::RunDiag { kind, .. } => match self.run_diag(&kind) {
                Ok(text) => IpcResponse { ok: true, error: String::new(), snapshot: None, config: None, text: Some(text) },
                Err(e) => IpcResponse::err(e),
            },
        }
    }
}

pub fn spawn_ipc_server(shared: Arc<SharedDaemonState>, stop: Arc<AtomicBool>) {
    let token = ensure_token();
    thread::spawn(move || {
        let Ok(listener) = TcpListener::bind(IPC_ADDR) else {
            eprintln!("[crosec-fan] IPC failed to bind {IPC_ADDR}");
            return;
        };
        // Blocking accept = 0.0ms IPC latency and 0% idle wakeups (woken by wake_ipc_server on stop)
        for incoming in listener.incoming() {
            if stop.load(Ordering::Relaxed) {
                break;
            }
            match incoming {
                Ok(stream) => {
                    let sh = shared.clone();
                    let tok = token.clone();
                    thread::spawn(move || {
                        let _ = stream.set_nodelay(true);
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        let Ok(clone_s) = stream.try_clone() else { return; };
                        let mut reader = BufReader::new(clone_s);
                        let mut line = String::new();
                        if reader.read_line(&mut line).is_ok() && !line.trim().is_empty() {
                            let resp = match serde_json::from_str::<IpcRequest>(line.trim()) {
                                Ok(req) => sh.handle_request(req, &tok),
                                Err(e) => IpcResponse::err(format!("bad request: {e}")),
                            };
                            let mut w = stream;
                            if let Ok(mut js) = serde_json::to_string(&resp) {
                                js.push('\n');
                                let _ = w.write_all(js.as_bytes());
                            }
                        }
                    });
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(50));
                }
            }
        }
    });
}

pub fn wake_ipc_server() {
    let _ = TcpStream::connect_timeout(&IPC_ADDR.parse().unwrap(), Duration::from_millis(100));
}

pub fn ipc_call(req: IpcRequest) -> Result<IpcResponse, String> {
    let mut stream = TcpStream::connect_timeout(&IPC_ADDR.parse().unwrap(), Duration::from_millis(800))
        .map_err(|e| format!("CrosEcFan service offline ({e})"))?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(8)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    let mut line = serde_json::to_string(&req).map_err(|e| e.to_string())?;
    line.push('\n');
    stream.write_all(line.as_bytes()).map_err(|e| e.to_string())?;
    let mut reader = BufReader::new(stream);
    let mut reply = String::new();
    reader.read_line(&mut reply).map_err(|e| e.to_string())?;
    serde_json::from_str::<IpcResponse>(reply.trim()).map_err(|e| format!("bad ipc reply: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verify_kb_ipc_request_serialization() {
        let req_idle = IpcRequest::SetKbIdleDim { token: "t".into(), idle_sec: 30 };
        let js_idle = serde_json::to_string(&req_idle).unwrap();
        assert!(js_idle.contains("\"op\":\"set_kb_idle_dim\""));
        let parsed: IpcRequest = serde_json::from_str(&js_idle).unwrap();
        match parsed {
            IpcRequest::SetKbIdleDim { idle_sec, .. } => assert_eq!(idle_sec, 30),
            _ => panic!("unexpected variant"),
        }

        // Default `sync_driver = true` when omitted by callers
        let raw_eph = r#"{"op":"set_kb_ephemeral","token":"t","percent":0,"dimmed":true}"#;
        let parsed_eph: IpcRequest = serde_json::from_str(raw_eph).unwrap();
        match parsed_eph {
            IpcRequest::SetKbEphemeral { percent, dimmed, sync_driver, .. } => {
                assert_eq!(percent, 0);
                assert!(dimmed);
                assert!(sync_driver);
            }
            _ => panic!("unexpected variant"),
        }

        let req_hb = IpcRequest::KbIdleHeartbeat { token: "t".into() };
        let js_hb = serde_json::to_string(&req_hb).unwrap();
        assert!(js_hb.contains("\"op\":\"kb_idle_heartbeat\""));
        let parsed_hb: IpcRequest = serde_json::from_str(&js_hb).unwrap();
        assert!(matches!(parsed_hb, IpcRequest::KbIdleHeartbeat { .. }));
    }

    #[test]
    fn verify_kb_idle_lease_expiry_logic() {
        let now = Instant::now();
        let future = now + Duration::from_secs(KB_IDLE_LEASE_SECS);
        let past = now - Duration::from_secs(1);

        // Not dimmed -> never expired
        assert!(!is_kb_idle_lease_expired(false, None, now));
        assert!(!is_kb_idle_lease_expired(false, Some(past), now));

        // Dimmed with active future lease -> not expired
        assert!(!is_kb_idle_lease_expired(true, Some(future), now));

        // Dimmed at or past lease deadline -> expired
        assert!(is_kb_idle_lease_expired(true, Some(now), now));
        assert!(is_kb_idle_lease_expired(true, Some(past), now));

        // Dimmed without a lease -> fail-safe expired so keyboard can never get stuck dark
        assert!(is_kb_idle_lease_expired(true, None, now));
    }
}
