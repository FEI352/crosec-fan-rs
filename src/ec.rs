use serde::{Deserialize, Serialize};
use std::fmt;

// ChromeOS EC Host Commands & Memory Map Offsets (verified against coolstar/crosecbus & ChromiumOS ec_commands.h)
pub const EC_MEMMAP_TEMP_SENSOR: u32 = 0x00;
pub const EC_MEMMAP_FAN: usize = 0x10;
pub const EC_MEMMAP_TEMP_SENSOR_B: usize = 0x18;
pub const EC_MEMMAP_ID: usize = 0x20;
pub const EC_MEMMAP_THERMAL_VERSION: usize = 0x23;
pub const EC_MEMMAP_THERMAL_BLOCK_LEN: u32 = 0x24;

pub const EC_MEMMAP_BATT_BASE: u32 = 0x40;
pub const EC_MEMMAP_BATT_LEN: u32 = 0x40; // 0x40..0x7F

pub const EC_TEMP_SENSOR_OFFSET: i32 = 200;
pub const EC_TEMP_SENSOR_NOT_CALIBRATED: u8 = 0xFC;

pub const EC_FAN_SPEED_ENTRIES: usize = 4;
pub const EC_FAN_SPEED_NOT_PRESENT: u16 = 0xFFFF;
pub const EC_FAN_SPEED_STALLED: u16 = 0xFFFE;

pub const EC_CMD_GET_VERSION: u32 = 0x0002;
pub const EC_CMD_GET_CHIP_INFO: u32 = 0x0005;
pub const EC_CMD_PWM_GET_KEYBOARD_BACKLIGHT: u32 = 0x0022;
pub const EC_CMD_PWM_SET_KEYBOARD_BACKLIGHT: u32 = 0x0023;
pub const EC_CMD_PWM_SET_FAN_DUTY: u32 = 0x0024;
pub const EC_CMD_THERMAL_AUTO_FAN_CTRL: u32 = 0x0052;
pub const EC_CMD_TEMP_SENSOR_GET_INFO: u32 = 0x0070;
pub const EC_CMD_GPIO_GET: u32 = 0x0093;
pub const EC_CMD_CHARGE_CONTROL: u32 = 0x0096;
pub const EC_CMD_CHARGE_STATE: u32 = 0x00A0;
pub const EC_CMD_CHARGE_CURRENT_LIMIT: u32 = 0x00A1;
pub const EC_CMD_USB_PD_POWER_INFO: u32 = 0x0103;

pub const CHARGE_STATE_CMD_GET_STATE: u8 = 0;
pub const CHARGE_STATE_CMD_GET_PARAM: u8 = 1;
pub const CHARGE_STATE_CMD_SET_PARAM: u8 = 2;
pub const CS_PARAM_CHG_INPUT_CURRENT: u32 = 2;
pub const PD_POWER_CHARGING_PORT: u8 = 0xFF;

pub const EC_RES_INVALID_VERSION: u32 = 6;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TempSensorReading {
    pub index: usize,
    pub name: String,
    pub temp_c: i32,
    pub temp_k: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FanReading {
    pub index: usize,
    pub rpm: Option<u16>,
    pub stalled: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ThermalSnapshot {
    pub sensors: Vec<TempSensorReading>,
    pub fans: Vec<FanReading>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ChipInfo {
    pub vendor: String,
    pub name: String,
    pub revision: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct BatteryInfo {
    pub present: bool,
    pub ac_present: bool,
    pub charging: bool,
    pub discharging: bool,
    pub voltage_mv: u32,
    pub current_ma: i32,
    pub remaining_mah: u32,
    pub last_full_mah: u32,
    pub design_cap_mah: u32,
    pub design_voltage_mv: u32,
    pub cycle_count: u32,
    pub charge_pct: f32,
    pub health_pct: f32,
    pub power_w: f32,
    pub flags: u8,
    pub manufacturer: String,
    pub model: String,
    pub serial: String,
    pub chemistry: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ChargeControlState {
    pub supported: bool,
    pub mode: String, // "normal" | "idle" | "discharge"
    pub lower_soc: i8,
    pub upper_soc: i8,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct ChargerPowerInfo {
    pub supported: bool,
    pub ac: bool,
    pub chg_voltage_mv: i32,
    pub chg_current_ma: i32,
    pub input_current_ma: i32,
    pub pd_voltage_mv: u16,
    pub pd_current_max_ma: u16,
    pub pd_max_power_mw: u32,
    /// Some(true) when active-low EC_PROCHOT_IN_L == 0 (hardware PROCHOT asserted)
    pub prochot_asserted: Option<bool>,
}

#[derive(Debug)]
pub struct EcError(pub String);

impl fmt::Display for EcError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

fn parse_cstr(slice: &[u8]) -> String {
    let end = slice.iter().position(|b| *b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).trim().to_string()
}

pub struct CrosEc {
    inner: platform::EcHandle,
    sensor_names: Vec<Option<String>>,
}

impl CrosEc {
    pub fn open() -> Result<Self, EcError> {
        let inner = platform::EcHandle::open()?;
        let mut ec = Self {
            inner,
            sensor_names: vec![None; 24],
        };
        ec.discover_sensor_names();
        Ok(ec)
    }

    fn discover_sensor_names(&mut self) {
        for idx in 0..24u8 {
            if let Ok(resp) = self.inner.xcmd(EC_CMD_TEMP_SENSOR_GET_INFO, 0, &[idx], 33) {
                if resp.len() >= 32 {
                    let name = parse_cstr(&resp[..32]);
                    if !name.is_empty() {
                        self.sensor_names[idx as usize] = Some(name);
                    }
                }
            }
        }
    }

    pub fn get_version_strings(&self) -> Result<(String, String), EcError> {
        let resp = self.inner.xcmd(EC_CMD_GET_VERSION, 0, &[], 100)?;
        if resp.len() < 64 {
            return Err(EcError(format!("short version response ({} bytes)", resp.len())));
        }
        Ok((parse_cstr(&resp[0..32]), parse_cstr(&resp[32..64])))
    }

    pub fn get_chip_info(&self) -> Result<ChipInfo, EcError> {
        let resp = self.inner.xcmd(EC_CMD_GET_CHIP_INFO, 0, &[], 96)?;
        if resp.len() < 96 {
            return Err(EcError(format!("short chipinfo response ({} bytes)", resp.len())));
        }
        Ok(ChipInfo {
            vendor: parse_cstr(&resp[0..32]),
            name: parse_cstr(&resp[32..64]),
            revision: parse_cstr(&resp[64..96]),
        })
    }

    pub fn read_thermal_snapshot(&self) -> Result<ThermalSnapshot, EcError> {
        let mem = self.inner.rdmem(EC_MEMMAP_TEMP_SENSOR, EC_MEMMAP_THERMAL_BLOCK_LEN)?;
        if mem.len() < EC_MEMMAP_THERMAL_BLOCK_LEN as usize {
            return Err(EcError(format!("short memmap read ({} bytes)", mem.len())));
        }
        if mem[EC_MEMMAP_ID] != b'E' || mem[EC_MEMMAP_ID + 1] != b'C' {
            return Err(EcError(format!(
                "invalid EC memmap magic: {:02x} {:02x}",
                mem[EC_MEMMAP_ID], mem[EC_MEMMAP_ID + 1]
            )));
        }

        let thermal_ver = mem[EC_MEMMAP_THERMAL_VERSION];
        let mut sensors = Vec::new();
        for i in 0..16usize {
            let raw = mem[i];
            if raw < EC_TEMP_SENSOR_NOT_CALIBRATED {
                let temp_k = raw as i32 + EC_TEMP_SENSOR_OFFSET;
                let temp_c = temp_k - 273;
                let name = self.sensor_names[i].clone().unwrap_or_else(|| format!("Sensor{i}"));
                sensors.push(TempSensorReading { index: i, name, temp_c, temp_k });
            }
        }
        if thermal_ver >= 2 {
            for j in 0..8usize {
                let raw = mem[EC_MEMMAP_TEMP_SENSOR_B + j];
                if raw < EC_TEMP_SENSOR_NOT_CALIBRATED {
                    let idx = 16 + j;
                    let temp_k = raw as i32 + EC_TEMP_SENSOR_OFFSET;
                    let temp_c = temp_k - 273;
                    let name = self.sensor_names[idx].clone().unwrap_or_else(|| format!("Sensor{idx}"));
                    sensors.push(TempSensorReading { index: idx, name, temp_c, temp_k });
                }
            }
        }

        let mut fans = Vec::new();
        for f in 0..EC_FAN_SPEED_ENTRIES {
            let off = EC_MEMMAP_FAN + f * 2;
            let val = u16::from_le_bytes([mem[off], mem[off + 1]]);
            if val == EC_FAN_SPEED_NOT_PRESENT {
                continue;
            }
            if val == EC_FAN_SPEED_STALLED {
                fans.push(FanReading { index: f, rpm: None, stalled: true });
            } else {
                fans.push(FanReading { index: f, rpm: Some(val), stalled: false });
            }
        }

        Ok(ThermalSnapshot { sensors, fans })
    }

    pub fn read_battery_info(&self) -> Result<BatteryInfo, EcError> {
        let mem = self.inner.rdmem(EC_MEMMAP_BATT_BASE, EC_MEMMAP_BATT_LEN)?;
        if mem.len() < 0x40 {
            return Err(EcError(format!("short battery memmap read ({} bytes)", mem.len())));
        }
        let u32_at = |off: usize| u32::from_le_bytes([mem[off], mem[off + 1], mem[off + 2], mem[off + 3]]);
        let voltage_mv = u32_at(0x00);
        let rate_raw = u32_at(0x04);
        let remaining_mah = u32_at(0x08);
        let flags = mem[0x0C];
        let design_cap_mah = u32_at(0x10);
        let design_voltage_mv = u32_at(0x14);
        let last_full_mah = u32_at(0x18);
        let cycle_count = u32_at(0x1C);

        let ac_present = (flags & 0x01) != 0;
        let present = (flags & 0x02) != 0;
        let discharging = (flags & 0x04) != 0;
        let charging = (flags & 0x08) != 0;

        let mag_ma = if (rate_raw as i32) < 0 {
            (rate_raw as i32).wrapping_neg()
        } else {
            rate_raw as i32
        };
        let current_ma = if discharging { -mag_ma } else { mag_ma };
        let charge_pct = if last_full_mah > 0 {
            ((remaining_mah as f32 / last_full_mah as f32) * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        let health_pct = if design_cap_mah > 0 {
            ((last_full_mah as f32 / design_cap_mah as f32) * 100.0).clamp(0.0, 120.0)
        } else {
            0.0
        };
        let power_w = (voltage_mv as f32 * current_ma as f32) / 1_000_000.0;

        Ok(BatteryInfo {
            present,
            ac_present,
            charging,
            discharging,
            voltage_mv,
            current_ma,
            remaining_mah,
            last_full_mah,
            design_cap_mah,
            design_voltage_mv,
            cycle_count,
            charge_pct,
            health_pct,
            power_w,
            flags,
            manufacturer: parse_cstr(&mem[0x20..0x28]),
            model: parse_cstr(&mem[0x28..0x30]),
            serial: parse_cstr(&mem[0x30..0x38]),
            chemistry: parse_cstr(&mem[0x38..0x40]),
        })
    }

    pub fn get_keyboard_backlight(&self) -> Option<u8> {
        let resp = self.inner.xcmd(EC_CMD_PWM_GET_KEYBOARD_BACKLIGHT, 0, &[], 2).ok()?;
        if resp.len() >= 2 {
            if resp[1] == 0 { Some(0) } else { Some(resp[0].min(100)) }
        } else {
            None
        }
    }

    /// Writes directly to ChromeOS EC via EC_CMD_PWM_SET_KEYBOARD_BACKLIGHT (0x0023) without
    /// touching `croskblight.sys` (used for smooth intermediate fade steps or direct fallback).
    pub fn set_keyboard_backlight_direct_ec(&self, percent: u8) -> Result<(), EcError> {
        let pct = percent.min(100);
        self.inner.xcmd(EC_CMD_PWM_SET_KEYBOARD_BACKLIGHT, 0, &[pct], 0)?;
        Ok(())
    }

    /// Sets keyboard backlight brightness (`0..=100`).
    /// On Windows, writes through `croskblight.sys` HID Output Report FIRST so kernel
    /// `DevContext->currentBrightness` stays 100% synced across S0ix sleep/resume, then
    /// verifies/falls back to direct `EC_CMD_PWM_SET_KEYBOARD_BACKLIGHT` so both stay aligned.
    pub fn set_keyboard_backlight(&self, percent: u8) -> Result<(), EcError> {
        let pct = percent.min(100);
        #[cfg(windows)]
        {
            match crate::hid_kb::croskblight_set(pct) {
                Ok(()) => {
                    // Verify EC matches; if EC somehow disagrees, sync EC directly too.
                    if self.get_keyboard_backlight() != Some(pct) {
                        let _ = self.set_keyboard_backlight_direct_ec(pct);
                    }
                    return Ok(());
                }
                Err(_hid_err) => {
                    // Fallback to direct EC write if croskblight.sys is unavailable/busy
                    return self.set_keyboard_backlight_direct_ec(pct);
                }
            }
        }
        #[cfg(not(windows))]
        {
            self.set_keyboard_backlight_direct_ec(pct)
        }
    }

    pub fn get_charge_control(&self) -> ChargeControlState {
        // EC_CMD_CHARGE_CONTROL v2/v3 GET: mode=0, cmd=1 (GET), flags=0, lower=-1, upper=-1
        let req = [0u8, 0, 0, 0, 1, 0, 0xFF, 0xFF];
        for ver in [3u32, 2u32] {
            if let Ok(resp) = self.inner.xcmd(EC_CMD_CHARGE_CONTROL, ver, &req, 8) {
                if resp.len() >= 6 {
                    let mode_u32 = u32::from_le_bytes([resp[0], resp[1], resp[2], resp[3]]);
                    let mode = match mode_u32 {
                        0 => "normal",
                        1 => "idle",
                        2 => "discharge",
                        _ => "unknown",
                    }
                    .to_string();
                    return ChargeControlState {
                        supported: true,
                        mode,
                        lower_soc: resp[4] as i8,
                        upper_soc: resp[5] as i8,
                    };
                }
            }
        }
        ChargeControlState::default()
    }

    pub fn set_charge_control(&self, mode: &str, lower: i8, upper: i8) -> Result<(), EcError> {
        let mode_val: u32 = match mode.to_ascii_lowercase().as_str() {
            "idle" => 1,
            "discharge" => 2,
            _ => 0,
        };
        let mb = mode_val.to_le_bytes();
        // v2/v3 SET: mode(4) + cmd(0=SET) + flags(0) + lower(i8) + upper(i8)
        let req = [mb[0], mb[1], mb[2], mb[3], 0, 0, lower as u8, upper as u8];
        for ver in [3u32, 2u32] {
            match self.inner.xcmd(EC_CMD_CHARGE_CONTROL, ver, &req, 8) {
                Ok(_) => return Ok(()),
                Err(e) if e.0.contains(&format!("EC_RES={EC_RES_INVALID_VERSION}")) => continue,
                Err(e) => return Err(e),
            }
        }
        // Fallback v1 (mode only, no sustainer)
        self.inner.xcmd(EC_CMD_CHARGE_CONTROL, 1, &mb, 0)?;
        Ok(())
    }

    pub fn set_charge_current_limit(&self, ma: u32) -> Result<(), EcError> {
        self.inner.xcmd(EC_CMD_CHARGE_CURRENT_LIMIT, 0, &ma.to_le_bytes(), 0)?;
        Ok(())
    }

    /// EC_CMD_CHARGE_STATE (0x00A0) GET_STATE -> (ac, chg_voltage_mv, chg_current_ma, chg_input_current_ma, soc)
    pub fn get_charge_state(&self) -> Result<(bool, i32, i32, i32, i32), EcError> {
        // struct ec_params_charge_state is __ec_todo_packed (9 bytes: u8 cmd + u32 param + u32 value)
        let req = [CHARGE_STATE_CMD_GET_STATE, 0, 0, 0, 0, 0, 0, 0, 0];
        let resp = self.inner.xcmd(EC_CMD_CHARGE_STATE, 0, &req, 20)?;
        if resp.len() < 20 {
            return Err(EcError(format!("short charge_state response ({} bytes)", resp.len())));
        }
        let i32_at = |off: usize| i32::from_le_bytes([resp[off], resp[off + 1], resp[off + 2], resp[off + 3]]);
        Ok((i32_at(0) != 0, i32_at(4), i32_at(8), i32_at(12), i32_at(16)))
    }

    /// EC_CMD_CHARGE_STATE (0x00A0) SET_PARAM(CS_PARAM_CHG_INPUT_CURRENT = 2, ma)
    pub fn set_input_current_limit(&self, ma: u32) -> Result<(), EcError> {
        let mut req = [0u8; 9];
        req[0] = CHARGE_STATE_CMD_SET_PARAM;
        req[1..5].copy_from_slice(&CS_PARAM_CHG_INPUT_CURRENT.to_le_bytes());
        req[5..9].copy_from_slice(&ma.to_le_bytes());
        self.inner.xcmd(EC_CMD_CHARGE_STATE, 0, &req, 0)?;
        Ok(())
    }

    /// EC_CMD_USB_PD_POWER_INFO (0x0103) -> (role, voltage_max_mv, current_max_ma, max_power_mw)
    pub fn get_pd_power_info(&self, port: u8) -> Result<(u8, u16, u16, u32), EcError> {
        let resp = self.inner.xcmd(EC_CMD_USB_PD_POWER_INFO, 0, &[port], 16)?;
        if resp.len() < 16 {
            return Err(EcError(format!("short usb_pd_power_info response ({} bytes)", resp.len())));
        }
        let role = resp[0];
        let voltage_max = u16::from_le_bytes([resp[4], resp[5]]);
        let current_max = u16::from_le_bytes([resp[8], resp[9]]);
        let max_power = u32::from_le_bytes([resp[12], resp[13], resp[14], resp[15]]);
        Ok((role, voltage_max, current_max, max_power))
    }

    /// EC_CMD_GPIO_GET (0x0093) by exact GPIO name (tries v1 EC_GPIO_GET_BY_NAME, then v0)
    pub fn get_gpio_by_name(&self, name: &str) -> Option<u8> {
        let nb = name.as_bytes();
        let copy_len = nb.len().min(31);
        let mut req_v1 = [0u8; 33];
        req_v1[0] = 0; // EC_GPIO_GET_BY_NAME
        req_v1[1..1 + copy_len].copy_from_slice(&nb[..copy_len]);
        if let Ok(resp) = self.inner.xcmd(EC_CMD_GPIO_GET, 1, &req_v1, 1) {
            if !resp.is_empty() {
                return Some(resp[0]);
            }
        }
        let mut req_v0 = [0u8; 32];
        req_v0[..copy_len].copy_from_slice(&nb[..copy_len]);
        if let Ok(resp) = self.inner.xcmd(EC_CMD_GPIO_GET, 0, &req_v0, 1) {
            if !resp.is_empty() {
                return Some(resp[0]);
            }
        }
        None
    }

    pub fn read_charger_power_info(&self) -> ChargerPowerInfo {
        let mut info = ChargerPowerInfo::default();
        if let Ok((ac, chg_v, chg_i, in_i, _soc)) = self.get_charge_state() {
            info.supported = true;
            info.ac = ac;
            info.chg_voltage_mv = chg_v;
            info.chg_current_ma = chg_i;
            info.input_current_ma = in_i;
        }
        if info.ac {
            // Query active PD charging port (0xFF), fallback to scanning ports 0..=2 for SINK (role == 2)
            let pd = self
                .get_pd_power_info(PD_POWER_CHARGING_PORT)
                .ok()
                .filter(|(role, _, cmax, _)| *role == 2 && *cmax > 0)
                .or_else(|| {
                    (0u8..=2)
                        .filter_map(|p| self.get_pd_power_info(p).ok())
                        .find(|(role, _, cmax, _)| *role == 2 && *cmax > 0)
                });
            if let Some((_, vmax, cmax, pmax)) = pd {
                info.pd_voltage_mv = vmax;
                info.pd_current_max_ma = cmax;
                info.pd_max_power_mw = pmax;
            }
            // Active-low EC_PROCHOT_IN_L: 0 = charger/VRM asserting PROCHOT, 1 = healthy
            if let Some(val) = self.get_gpio_by_name("EC_PROCHOT_IN_L") {
                info.prochot_asserted = Some(val == 0);
            }
        } else if info.supported {
            info.prochot_asserted = Some(false);
        }
        info
    }

    pub fn set_fan_duty_all(&self, percent: u8) -> Result<(), EcError> {
        let pct = (percent.min(100) as u32).to_le_bytes();
        match self.inner.xcmd(EC_CMD_PWM_SET_FAN_DUTY, 0, &pct, 0) {
            Ok(_) => Ok(()),
            Err(e) if e.0.contains(&format!("EC_RES={EC_RES_INVALID_VERSION}")) => {
                for fan_idx in 0..EC_FAN_SPEED_ENTRIES as u8 {
                    let mut payload = [0u8; 5];
                    payload[0..4].copy_from_slice(&pct);
                    payload[4] = fan_idx;
                    let _ = self.inner.xcmd(EC_CMD_PWM_SET_FAN_DUTY, 1, &payload, 0);
                }
                Ok(())
            }
            Err(e) => Err(e),
        }
    }

    pub fn set_fan_auto_all(&self) -> Result<(), EcError> {
        match self.inner.xcmd(EC_CMD_THERMAL_AUTO_FAN_CTRL, 0, &[], 0) {
            Ok(_) => Ok(()),
            Err(e) if e.0.contains(&format!("EC_RES={EC_RES_INVALID_VERSION}")) => {
                for fan_idx in 0..EC_FAN_SPEED_ENTRIES as u8 {
                    let _ = self.inner.xcmd(EC_CMD_THERMAL_AUTO_FAN_CTRL, 1, &[fan_idx], 0);
                }
                Ok(())
            }
            Err(e) => Err(e),
        }
    }
}

#[cfg(windows)]
mod platform {
    use super::EcError;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::thread;
    use std::time::Duration;

    type Handle = *mut c_void;
    const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;

    const IOCTL_CROSEC_XCMD: u32 = (0x80EC << 16) | (3 << 14) | (0x801 << 2);
    const IOCTL_CROSEC_RDMEM: u32 = (0x80EC << 16) | (1 << 14) | (0x802 << 2);
    const CROSEC_MEMMAP_SIZE: usize = 0xFF;

    #[repr(C)]
    struct CrosEcCommandHeader {
        version: u32,
        command: u32,
        out_size: u32,
        in_size: u32,
        result: u32,
    }

    #[repr(C)]
    struct CrosEcReadMem {
        offset: u32,
        bytes: u32,
        buffer: [u8; CROSEC_MEMMAP_SIZE],
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *mut c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: Handle,
        ) -> Handle;
        fn DeviceIoControl(
            h_device: Handle,
            dw_io_control_code: u32,
            lp_in_buffer: *mut c_void,
            n_in_buffer_size: u32,
            lp_out_buffer: *mut c_void,
            n_out_buffer_size: u32,
            lp_bytes_returned: *mut u32,
            lp_overlapped: *mut c_void,
        ) -> i32;
        fn CloseHandle(h_object: Handle) -> i32;
        fn GetLastError() -> u32;
    }

    pub struct EcHandle {
        handle: Handle,
    }

    unsafe impl Send for EcHandle {}

    impl Drop for EcHandle {
        fn drop(&mut self) {
            if self.handle != INVALID_HANDLE_VALUE && !self.handle.is_null() {
                unsafe { CloseHandle(self.handle) };
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    impl EcHandle {
        pub fn open() -> Result<Self, EcError> {
            let mut last_err = 0u32;
            for dev in [r"\\.\GOOG0004", r"\\.\CrosEC"] {
                let wide = to_wide(dev);
                let h = unsafe {
                    CreateFileW(
                        wide.as_ptr(),
                        GENERIC_READ | GENERIC_WRITE,
                        FILE_SHARE_READ | FILE_SHARE_WRITE,
                        std::ptr::null_mut(),
                        OPEN_EXISTING,
                        0,
                        std::ptr::null_mut(),
                    )
                };
                if h != INVALID_HANDLE_VALUE && !h.is_null() {
                    return Ok(Self { handle: h });
                }
                last_err = unsafe { GetLastError() };
            }
            Err(EcError(format!(
                "failed to open \\\\.\\GOOG0004 or \\\\.\\CrosEC (Win32 error {last_err})"
            )))
        }

        pub fn rdmem(&self, offset: u32, bytes: u32) -> Result<Vec<u8>, EcError> {
            if (offset as usize) + (bytes as usize) > CROSEC_MEMMAP_SIZE {
                return Err(EcError("rdmem out of range".into()));
            }
            let mut req = CrosEcReadMem {
                offset,
                bytes,
                buffer: [0u8; CROSEC_MEMMAP_SIZE],
            };
            let mut returned: u32 = 0;
            let sz = size_of::<CrosEcReadMem>() as u32;
            let ok = unsafe {
                DeviceIoControl(
                    self.handle,
                    IOCTL_CROSEC_RDMEM,
                    &mut req as *mut _ as *mut c_void,
                    sz,
                    &mut req as *mut _ as *mut c_void,
                    sz,
                    &mut returned,
                    std::ptr::null_mut(),
                )
            };
            if ok == 0 {
                let err = unsafe { GetLastError() };
                return Err(EcError(format!("IOCTL_CROSEC_RDMEM failed (Win32 error {err})")));
            }
            let take = (req.bytes as usize).min(bytes as usize).min(CROSEC_MEMMAP_SIZE);
            Ok(req.buffer[..take].to_vec())
        }

        pub fn xcmd(&self, command: u32, version: u32, out_data: &[u8], in_size: usize) -> Result<Vec<u8>, EcError> {
            let hdr_sz = size_of::<CrosEcCommandHeader>();
            let data_cap = out_data.len().max(in_size);
            let total = hdr_sz + data_cap;

            for attempt in 0..4 {
                let mut buf = vec![0u8; total];
                let hdr = CrosEcCommandHeader {
                    version,
                    command,
                    out_size: out_data.len() as u32,
                    in_size: in_size as u32,
                    result: 0xFF,
                };
                unsafe {
                    std::ptr::copy_nonoverlapping(&hdr as *const _ as *const u8, buf.as_mut_ptr(), hdr_sz);
                }
                if !out_data.is_empty() {
                    buf[hdr_sz..hdr_sz + out_data.len()].copy_from_slice(out_data);
                }
                let mut returned: u32 = 0;
                let ok = unsafe {
                    DeviceIoControl(
                        self.handle,
                        IOCTL_CROSEC_XCMD,
                        buf.as_mut_ptr() as *mut c_void,
                        total as u32,
                        buf.as_mut_ptr() as *mut c_void,
                        total as u32,
                        &mut returned,
                        std::ptr::null_mut(),
                    )
                };
                if ok == 0 {
                    let err = unsafe { GetLastError() };
                    if attempt < 3 && matches!(err, 1237 | 170 | 21) {
                        thread::sleep(Duration::from_millis(5));
                        continue;
                    }
                    return Err(EcError(format!("IOCTL_CROSEC_XCMD(0x{command:04x}) failed (Win32 error {err})")));
                }
                let res_code = u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]);
                if res_code != 0 {
                    return Err(EcError(format!("EC command 0x{command:04x} returned EC_RES={res_code}")));
                }
                let reply_len = (returned as usize).saturating_sub(hdr_sz).min(in_size);
                return Ok(buf[hdr_sz..hdr_sz + reply_len].to_vec());
            }
            Err(EcError(format!("IOCTL_CROSEC_XCMD(0x{command:04x}) retries exhausted")))
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::EcError;
    use std::fs::{File, OpenOptions};
    use std::mem::size_of;
    use std::os::unix::io::AsRawFd;

    const CROS_EC_DEV_IOCXCMD_V2: u64 = 0xC014_EC00;
    const CROS_EC_DEV_IOCRDMEM_V2: u64 = 0xC108_EC01;
    const CROSEC_MEMMAP_SIZE: usize = 0xFF;

    #[repr(C)]
    struct CrosEcCommandHeader {
        version: u32,
        command: u32,
        out_size: u32,
        in_size: u32,
        result: u32,
    }

    #[repr(C)]
    struct CrosEcReadMem {
        offset: u32,
        bytes: u32,
        buffer: [u8; CROSEC_MEMMAP_SIZE],
    }

    extern "C" {
        fn ioctl(fd: i32, request: u64, ...) -> i32;
    }

    pub struct EcHandle {
        file: File,
    }

    impl EcHandle {
        pub fn open() -> Result<Self, EcError> {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .open("/dev/cros_ec")
                .map_err(|e| EcError(format!("open /dev/cros_ec failed: {e}")))?;
            Ok(Self { file })
        }

        pub fn rdmem(&self, offset: u32, bytes: u32) -> Result<Vec<u8>, EcError> {
            if (offset as usize) + (bytes as usize) > CROSEC_MEMMAP_SIZE {
                return Err(EcError("rdmem out of range".into()));
            }
            let mut req = CrosEcReadMem { offset, bytes, buffer: [0u8; CROSEC_MEMMAP_SIZE] };
            let ret = unsafe { ioctl(self.file.as_raw_fd(), CROS_EC_DEV_IOCRDMEM_V2, &mut req) };
            if ret < 0 {
                return Err(EcError(format!("CROS_EC_DEV_IOCRDMEM_V2 failed: {}", std::io::Error::last_os_error())));
            }
            let take = (ret as usize).min(bytes as usize).min(CROSEC_MEMMAP_SIZE);
            Ok(req.buffer[..take].to_vec())
        }

        pub fn xcmd(&self, command: u32, version: u32, out_data: &[u8], in_size: usize) -> Result<Vec<u8>, EcError> {
            let hdr_sz = size_of::<CrosEcCommandHeader>();
            let mut buf = vec![0u8; hdr_sz + out_data.len().max(in_size)];
            let hdr = CrosEcCommandHeader {
                version,
                command,
                out_size: out_data.len() as u32,
                in_size: in_size as u32,
                result: 0xFF,
            };
            unsafe {
                std::ptr::copy_nonoverlapping(&hdr as *const _ as *const u8, buf.as_mut_ptr(), hdr_sz);
            }
            if !out_data.is_empty() {
                buf[hdr_sz..hdr_sz + out_data.len()].copy_from_slice(out_data);
            }
            let ret = unsafe { ioctl(self.file.as_raw_fd(), CROS_EC_DEV_IOCXCMD_V2, buf.as_mut_ptr()) };
            if ret < 0 {
                return Err(EcError(format!("CROS_EC_DEV_IOCXCMD_V2 failed: {}", std::io::Error::last_os_error())));
            }
            let res_code = u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]);
            if res_code != 0 {
                return Err(EcError(format!("EC command 0x{command:04x} returned EC_RES={res_code}")));
            }
            let take = (ret as usize).min(in_size);
            Ok(buf[hdr_sz..hdr_sz + take].to_vec())
        }
    }
}

#[cfg(test)]
mod tests {
    use std::mem::size_of;

    #[repr(C)]
    struct HdrCheck {
        version: u32,
        command: u32,
        out_size: u32,
        in_size: u32,
        result: u32,
    }

    #[repr(C)]
    struct RdMemCheck {
        offset: u32,
        bytes: u32,
        buffer: [u8; 0xFF],
    }

    #[test]
    fn verify_kernel_abi_sizes_and_ioctls() {
        assert_eq!(size_of::<HdrCheck>(), 20);
        assert_eq!(size_of::<RdMemCheck>(), 264);
        assert_eq!((0x80ECu32 << 16) | (3 << 14) | (0x801 << 2), 0x80EC_E004);
        assert_eq!((0x80ECu32 << 16) | (1 << 14) | (0x802 << 2), 0x80EC_6008);
        assert_eq!(super::EC_CMD_GPIO_GET, 0x0093);
        assert_eq!(super::EC_CMD_CHARGE_STATE, 0x00A0);
        assert_eq!(super::EC_CMD_USB_PD_POWER_INFO, 0x0103);
        let mut req = [0u8; 9];
        req[0] = super::CHARGE_STATE_CMD_SET_PARAM;
        req[1..5].copy_from_slice(&super::CS_PARAM_CHG_INPUT_CURRENT.to_le_bytes());
        req[5..9].copy_from_slice(&2850u32.to_le_bytes());
        assert_eq!(req, [2, 2, 0, 0, 0, 0x22, 0x0B, 0, 0]);
    }
}
