use crate::config::Config;
use crate::ec::{BatteryInfo, ChargeControlState, ChipInfo, CrosEc, FanReading, TempSensorReading};
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const IPC_ADDR: &str = "127.0.0.1:19804";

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
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum IpcRequest {
    Snapshot { token: String },
    GetConfig { token: String },
    SaveConfig { token: String, config: Config },
    SetMode { token: String, mode: String, fixed_duty: Option<u8>, profile: Option<String> },
    SetKbLight { token: String, percent: u8 },
    SetChargeControl { token: String, mode: String, lower: i8, upper: i8 },
    SetChargeCurrentLimit { token: String, ma: u32 },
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
            ..Default::default()
        };

        let _ = self.with_ec(|ec| {
            snap.connected = true;
            if let Ok((ro, rw)) = ec.get_version_strings() {
                snap.ec_ro_version = ro;
                snap.ec_rw_version = rw;
            }
            if let Ok(ci) = ec.get_chip_info() {
                snap.chip = ci;
            }
            if let Ok(th) = ec.read_thermal_snapshot() {
                snap.sensors = th.sensors;
                snap.fans = th.fans;
            }
            snap.kblight_pct = ec.get_keyboard_backlight();
            snap.battery = ec.read_battery_info().ok();
            snap.charge_control = ec.get_charge_control();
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
            | IpcRequest::SetChargeControl { token, .. }
            | IpcRequest::SetChargeCurrentLimit { token, .. }
            | IpcRequest::RunDiag { token, .. } => token.as_str(),
        };
        if req_tok != expected_token {
            return IpcResponse::err("unauthorized ipc token");
        }

        match req {
            IpcRequest::Snapshot { .. } => IpcResponse {
                ok: true,
                error: String::new(),
                snapshot: Some(self.build_snapshot()),
                config: None,
                text: None,
            },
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
                IpcResponse { ok: true, error: String::new(), snapshot: None, config: Some(out_cfg), text: None }
            }
            IpcRequest::SetKbLight { percent, .. } => match self.with_ec(|ec| ec.set_keyboard_backlight(percent).map_err(|e| e.0)) {
                Ok(()) => IpcResponse { ok: true, error: String::new(), snapshot: None, config: None, text: None },
                Err(e) => IpcResponse::err(e),
            },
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
        let _ = listener.set_nonblocking(true);
        while !stop.load(Ordering::Relaxed) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let sh = shared.clone();
                    let tok = token.clone();
                    thread::spawn(move || {
                        let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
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
                Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(60));
                }
                Err(_) => {
                    thread::sleep(Duration::from_millis(200));
                }
            }
        }
    });
}

pub fn ipc_call(req: IpcRequest) -> Result<IpcResponse, String> {
    let mut stream = TcpStream::connect_timeout(&IPC_ADDR.parse().unwrap(), Duration::from_millis(800))
        .map_err(|e| format!("CrosEcFan service offline ({e})"))?;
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
