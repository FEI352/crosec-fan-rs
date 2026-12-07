//! Native Win32 HID integration for ChromeOS EC keyboard backlight (`croskblight.sys`)
//! and Consumer-Control keyboard backlight hotkeys (`croskbhidremapper` COL02),
//! plus Windows user-idle & convertible slate/tablet-mode queries.
//!
//! Hardware-verified HID capabilities on HP Elite Dragonfly Chromebook (Dragonfly-WIN):
//! - `croskblight.sys`:
//!   VID=0x18D1, PID=0x0002, UsagePage=0xFF00, Usage=0x0001, InLen=2, OutLen=3, FeatLen=0
//!   * Set brightness: Output report `[0x01, 0x01, percent]` -> updates kernel
//!     `DevContext->currentBrightness` AND EC `EC_CMD_PWM_SET_KEYBOARD_BACKLIGHT`.
//!   * Get brightness: Output report `[0x01, 0x00, 0x00]` -> Input report `[0x01, cached_brightness]`.
//! - `croskbhidremapper` COL02:
//!   VID=0x18D1, PID=0x0303, UsagePage=0x000C, Usage=0x0001, InLen=2, OutLen=0, FeatLen=0
//!   * Input report: `buf[0] = 0x08` (ReportID), `buf[1] = ControlCode`:
//!     `0x04` = KBLT_UP, `0x08` = KBLT_DN, `0x10` = KBLT_TOGGLE, `0x00` = release.
//!   * SAFETY: Always uses `FILE_SHARE_READ | FILE_SHARE_WRITE`, metadata-only (`desired_access = 0`)
//!     enumeration probing, and explicitly refuses `UsagePage=0x0001 / Usage=0x0006` (standard keyboard)
//!     as well as `vid_18d1&pid_0303` COL01.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

pub const CROSKBLIGHT_VID: u16 = 0x18D1;
pub const CROSKBLIGHT_PID: u16 = 0x0002;
pub const CROSKBLIGHT_USAGE_PAGE: u16 = 0xFF00;
pub const CROSKBLIGHT_USAGE: u16 = 0x0001;

pub const CROSKB_REMAPPER_VID: u16 = 0x18D1;
pub const CROSKB_REMAPPER_PID: u16 = 0x0303;
pub const CROSKB_REMAPPER_USAGE_PAGE: u16 = 0x000C;
pub const CROSKB_REMAPPER_USAGE: u16 = 0x0001;

pub const HID_USAGE_PAGE_GENERIC_DESKTOP: u16 = 0x0001;
pub const HID_USAGE_KEYBOARD: u16 = 0x0006;

pub const KBLIGHT_REPORT_ID: u8 = 0x01;
pub const KBLIGHT_OP_GET: u8 = 0x00;
pub const KBLIGHT_OP_SET: u8 = 0x01;

pub const KBLT_REPORT_ID: u8 = 0x08;
pub const KBLT_CODE_UP: u8 = 0x04;
pub const KBLT_CODE_DOWN: u8 = 0x08;
pub const KBLT_CODE_TOGGLE: u8 = 0x10;

/// Keyboard backlight hotkey event decoded from `croskbhidremapper` COL02 input reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KbHotkey {
    Up,
    Down,
    Toggle,
}

/// Pure-Rust Win32 x64 ABI struct definitions kept compiled across targets so `cargo test`
/// on Linux x86_64 continuously verifies exact Windows x64 `size_of` / alignment invariants.
#[allow(dead_code)]
pub(crate) mod ffi_types {
    use std::ffi::c_void;
    use std::mem::size_of;

    #[repr(C)]
    #[derive(Clone, Copy, Default, Debug)]
    pub struct Guid {
        pub data1: u32,
        pub data2: u16,
        pub data3: u16,
        pub data4: [u8; 8],
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default, Debug)]
    pub struct SpDeviceInterfaceData {
        pub cb_size: u32,
        pub interface_class_guid: Guid,
        pub flags: u32,
        pub reserved: usize,
    }

    impl SpDeviceInterfaceData {
        #[allow(dead_code)]
        pub fn new() -> Self {
            Self {
                cb_size: size_of::<Self>() as u32,
                interface_class_guid: Guid::default(),
                flags: 0,
                reserved: 0,
            }
        }
    }

    /// On x64 (`pshpack8.h`), `sizeof(SP_DEVICE_INTERFACE_DETAIL_DATA_W) == 8` with
    /// `DevicePath` starting at byte offset 4. On 32-bit Windows (`pshpack1.h`), `cbSize == 6`.
    #[repr(C)]
    #[derive(Clone, Copy, Default, Debug)]
    pub struct SpDeviceInterfaceDetailDataW {
        pub cb_size: u32,
        pub device_path: [u16; 1],
    }

    #[cfg(target_pointer_width = "64")]
    pub const SP_DEVICE_INTERFACE_DETAIL_DATA_W_CB_SIZE: u32 = 8;
    #[cfg(target_pointer_width = "32")]
    pub const SP_DEVICE_INTERFACE_DETAIL_DATA_W_CB_SIZE: u32 = 6;

    /// Win32 `SP_DEVINFO_DATA`: x64 size = 32, align = 8, `cbSize` = 32.
    #[repr(C)]
    #[derive(Clone, Copy, Default, Debug)]
    pub struct SpDevinfoData {
        pub cb_size: u32,
        pub class_guid: Guid,
        pub dev_inst: u32,
        pub reserved: usize,
    }

    impl SpDevinfoData {
        #[allow(dead_code)]
        pub fn new() -> Self {
            Self {
                cb_size: size_of::<Self>() as u32,
                class_guid: Guid::default(),
                dev_inst: 0,
                reserved: 0,
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default, Debug)]
    pub struct HiddAttributes {
        pub size: u32,
        pub vendor_id: u16,
        pub product_id: u16,
        pub version_number: u16,
    }

    impl HiddAttributes {
        #[allow(dead_code)]
        pub fn new() -> Self {
            Self {
                size: size_of::<Self>() as u32,
                vendor_id: 0,
                product_id: 0,
                version_number: 0,
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    pub struct HidpCaps {
        pub usage: u16,
        pub usage_page: u16,
        pub input_report_byte_length: u16,
        pub output_report_byte_length: u16,
        pub feature_report_byte_length: u16,
        pub reserved: [u16; 17],
        pub number_link_collection_nodes: u16,
        pub number_input_button_caps: u16,
        pub number_input_value_caps: u16,
        pub number_input_data_indices: u16,
        pub number_output_button_caps: u16,
        pub number_output_value_caps: u16,
        pub number_output_data_indices: u16,
        pub number_feature_button_caps: u16,
        pub number_feature_value_caps: u16,
        pub number_feature_data_indices: u16,
    }

    impl Default for HidpCaps {
        fn default() -> Self {
            Self {
                usage: 0,
                usage_page: 0,
                input_report_byte_length: 0,
                output_report_byte_length: 0,
                feature_report_byte_length: 0,
                reserved: [0u16; 17],
                number_link_collection_nodes: 0,
                number_input_button_caps: 0,
                number_input_value_caps: 0,
                number_input_data_indices: 0,
                number_output_button_caps: 0,
                number_output_value_caps: 0,
                number_output_data_indices: 0,
                number_feature_button_caps: 0,
                number_feature_value_caps: 0,
                number_feature_data_indices: 0,
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy, Debug)]
    pub struct Overlapped {
        pub internal: usize,
        pub internal_high: usize,
        pub offset: u32,
        pub offset_high: u32,
        pub h_event: *mut c_void,
    }

    impl Overlapped {
        #[allow(dead_code)]
        pub fn with_event(h_event: *mut c_void) -> Self {
            Self {
                internal: 0,
                internal_high: 0,
                offset: 0,
                offset_high: 0,
                h_event,
            }
        }
    }

    #[repr(C)]
    #[derive(Clone, Copy, Default, Debug)]
    pub struct LastInputInfo {
        pub cb_size: u32,
        pub dw_time: u32,
    }

    impl LastInputInfo {
        #[allow(dead_code)]
        pub fn new() -> Self {
            Self {
                cb_size: size_of::<Self>() as u32,
                dw_time: 0,
            }
        }
    }
}

/// Build the HID Output Report for `croskblight.sys` set-brightness (`[0x01, 0x01, pct]`).
pub fn build_kblight_set_report(percent: u8, report_len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; report_len.max(3)];
    buf[0] = KBLIGHT_REPORT_ID;
    buf[1] = KBLIGHT_OP_SET;
    buf[2] = percent.min(100);
    buf
}

/// Build the HID Output Report for `croskblight.sys` get-brightness trigger (`[0x01, 0x00, 0x00]`).
pub fn build_kblight_get_report(report_len: usize) -> Vec<u8> {
    let mut buf = vec![0u8; report_len.max(3)];
    buf[0] = KBLIGHT_REPORT_ID;
    buf[1] = KBLIGHT_OP_GET;
    buf[2] = 0x00;
    buf
}

/// Parse the 2-byte HID Input Report returned by `croskblight.sys` (`[0x01, cached_brightness]`).
pub fn parse_kblight_get_reply(buf: &[u8]) -> Option<u8> {
    if buf.len() >= 2 && buf[0] == KBLIGHT_REPORT_ID {
        Some(buf[1].min(100))
    } else {
        None
    }
}

/// Decode a `croskbhidremapper` COL02 HID Input Report (`InLen=2` or `InLen=3`).
/// Checks `buf[0] == 0x08` and decodes `buf[1]` (`0x04=Up`, `0x08=Down`, `0x10=Toggle`).
pub fn parse_hotkey_report(buf: &[u8]) -> Option<KbHotkey> {
    if buf.len() < 2 || buf[0] != KBLT_REPORT_ID {
        return None;
    }
    match buf[1] {
        KBLT_CODE_UP => Some(KbHotkey::Up),
        KBLT_CODE_DOWN => Some(KbHotkey::Down),
        KBLT_CODE_TOGGLE => Some(KbHotkey::Toggle),
        _ => None,
    }
}

/// Hard safety predicate preventing any open/probe against standard HID keyboards
/// (`UsagePage=0x0001 / Usage=0x0006`) or `croskbhidremapper` COL01.
pub fn is_forbidden_hid_device(usage_page: u16, usage: u16, path_lower: &str) -> bool {
    if usage_page == HID_USAGE_PAGE_GENERIC_DESKTOP && usage == HID_USAGE_KEYBOARD {
        return true;
    }
    is_forbidden_hid_path(path_lower)
}

/// Pre-open path filter rejecting `croskbhidremapper` COL01 before even a metadata probe
/// (covers both `croskbhidremapper&col01` and `vid_18d1&pid_0303&col01` paths).
pub fn is_forbidden_hid_path(path_lower: &str) -> bool {
    (path_lower.contains("croskbhidremapper") || path_lower.contains("vid_18d1&pid_0303"))
        && path_lower.contains("col01")
}

/// Returns `true` if a PnP device instance ID identifies a ChromeOS EC tablet-mode switch (`ACPI\GOOG0006\...`).
pub fn is_tablet_mode_sensor_instance_id(instance_id: &str) -> bool {
    instance_id.to_ascii_lowercase().starts_with("acpi\\goog0006\\")
}

/// Compute elapsed user-idle milliseconds from Win32 `GetTickCount()` and `LASTINPUTINFO.dwTime`,
/// handling the 49.7-day `u32` wraparound cleanly via `wrapping_sub` and clamping tiny negative
/// timer skew (`> 0x8000_0000`) to `0`.
pub fn compute_idle_ms_u32(now_tick: u32, last_input_tick: u32) -> u64 {
    let diff = now_tick.wrapping_sub(last_input_tick);
    if diff > 0x8000_0000 {
        0
    } else {
        diff as u64
    }
}

/// Pure-Rust hotkey brightness step state machine (`+/-10%`, clamped `0..=100`, Toggle remembers last non-zero).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HotkeyBrightnessState {
    pub target: u8,
    pub last_nonzero: u8,
}

impl HotkeyBrightnessState {
    pub fn new(initial_target: u8) -> Self {
        let t = initial_target.min(100);
        Self {
            target: t,
            last_nonzero: if t > 0 { t } else { 50 },
        }
    }

    pub fn sync_target(&mut self, target: u8) {
        let t = target.min(100);
        self.target = t;
        if t > 0 {
            self.last_nonzero = t;
        }
    }

    pub fn apply(&mut self, hotkey: KbHotkey) -> u8 {
        match hotkey {
            KbHotkey::Up => {
                self.target = self.target.saturating_add(10).min(100);
                if self.target > 0 {
                    self.last_nonzero = self.target;
                }
            }
            KbHotkey::Down => {
                self.target = self.target.saturating_sub(10);
                if self.target > 0 {
                    self.last_nonzero = self.target;
                }
            }
            KbHotkey::Toggle => {
                if self.target > 0 {
                    self.last_nonzero = self.target;
                    self.target = 0;
                } else {
                    self.target = if self.last_nonzero > 0 { self.last_nonzero } else { 50 };
                }
            }
        }
        self.target
    }
}

/// Pure-Rust decision output for the safe idle-dim & tablet-mode state machine.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleDimAction {
    /// Do nothing (zero EC/HID writes).
    NoOp,
    /// Clear dimmed flag without writing hardware (used when user set target to 0 while dimmed).
    ClearDimmedNoWrite,
    /// Smoothly fade from current target down to 0% (`dimmed = true`).
    FadeToZero,
    /// Smoothly fade from 0% back to the exact persisted user `target` (`dimmed = false`).
    FadeToTarget(u8),
}

/// Evaluate one tick of the safe idle-dim policy:
/// - Never writes when `target == 0`.
/// - Never dims when `idle_sec == 0` (and restores if it was dimmed when user turned Auto-dim off).
/// - Dims to 0% when `idle_sec > 0 && target > 0` and either `!laptop_mode` (tablet mode) or
///   `idle_ms >= idle_sec * 1000`.
/// - Restores strictly to `target` (never hardcoded 100%!) on user activity in laptop mode.
pub fn evaluate_idle_dim(
    idle_sec: u32,
    target: u8,
    idle_ms: u64,
    laptop_mode: bool,
    currently_dimmed: bool,
) -> IdleDimAction {
    let target = target.min(100);
    if target == 0 {
        return if currently_dimmed {
            IdleDimAction::ClearDimmedNoWrite
        } else {
            IdleDimAction::NoOp
        };
    }
    if idle_sec == 0 {
        return if currently_dimmed {
            IdleDimAction::FadeToTarget(target)
        } else {
            IdleDimAction::NoOp
        };
    }
    let threshold_ms = (idle_sec as u64).saturating_mul(1000);
    let should_dim = !laptop_mode || idle_ms >= threshold_ms;
    if should_dim && !currently_dimmed {
        IdleDimAction::FadeToZero
    } else if !should_dim && currently_dimmed {
        IdleDimAction::FadeToTarget(target)
    } else {
        IdleDimAction::NoOp
    }
}

/// Compute `steps` linear interpolation targets from `from` to `to` (inclusive of `to` as final step).
pub fn compute_fade_steps(from: u8, to: u8, steps: usize) -> Vec<u8> {
    let from = from.min(100);
    let to = to.min(100);
    let n = steps.max(1);
    let mut out = Vec::with_capacity(n);
    for i in 1..=n {
        if i == n {
            out.push(to);
        } else {
            let frac = i as f32 / n as f32;
            let val = from as f32 + (to as f32 - from as f32) * frac;
            out.push(val.round().clamp(0.0, 100.0) as u8);
        }
    }
    out
}

/// Safely apply a daemon telemetry snapshot into the local KB controller state:
/// - Adopts `local_dimmed = true` when daemon reports `snap_dimmed == true` while local is `false`
///   (e.g., GUI restarted while daemon was holding dimmed state) so active input restores immediately.
/// - Never poisons `hk_state.target` with dimmed hardware `0%` (`snap_kblight_pct`): while either
///   `local_dimmed` or `snap_dimmed` is true, ONLY accepts explicit persisted `snap_kb_target`.
pub fn apply_kb_snapshot_sync(
    hk_state: &mut HotkeyBrightnessState,
    target_known: &mut bool,
    local_dimmed: &mut bool,
    snap_kb_target: Option<u8>,
    snap_kblight_pct: Option<u8>,
    snap_dimmed: bool,
) {
    if snap_dimmed && !*local_dimmed {
        *local_dimmed = true;
    }
    let safe_target = snap_kb_target.or_else(|| {
        if !*local_dimmed && !snap_dimmed {
            snap_kblight_pct
        } else {
            None
        }
    });
    if let Some(t) = safe_target {
        hk_state.sync_target(t);
        *target_known = true;
    }
}

#[cfg(windows)]
mod platform {
    use super::ffi_types::{
        Guid, HiddAttributes, HidpCaps, LastInputInfo, Overlapped, SpDeviceInterfaceData,
        SpDevinfoData, SP_DEVICE_INTERFACE_DETAIL_DATA_W_CB_SIZE,
    };
    use super::{
        build_kblight_get_report, build_kblight_set_report, compute_idle_ms_u32,
        is_forbidden_hid_device, is_forbidden_hid_path, is_tablet_mode_sensor_instance_id,
        parse_hotkey_report, parse_kblight_get_reply, KbHotkey, CROSKBLIGHT_PID,
        CROSKBLIGHT_USAGE, CROSKBLIGHT_USAGE_PAGE, CROSKBLIGHT_VID, CROSKB_REMAPPER_PID,
        CROSKB_REMAPPER_USAGE, CROSKB_REMAPPER_USAGE_PAGE, CROSKB_REMAPPER_VID, KBLT_CODE_TOGGLE,
    };
    use std::ffi::c_void;
    use std::ptr::{null, null_mut};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, OnceLock};
    use std::thread;
    use std::time::Duration;

    type Handle = *mut c_void;
    type HDevInfo = *mut c_void;
    type PHidpPreparsedData = *mut c_void;

    const INVALID_HANDLE_VALUE: Handle = -1isize as Handle;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const FILE_SHARE_READ: u32 = 0x0000_0001;
    const FILE_SHARE_WRITE: u32 = 0x0000_0002;
    const OPEN_EXISTING: u32 = 3;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;

    const DIGCF_PRESENT: u32 = 0x0000_0002;
    const DIGCF_ALLCLASSES: u32 = 0x0000_0004;
    const DIGCF_DEVICEINTERFACE: u32 = 0x0000_0010;
    const HIDP_STATUS_SUCCESS: u32 = 0x0011_0000;

    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    const ERROR_IO_PENDING: u32 = 997;
    const WAIT_OBJECT_0: u32 = 0x0000_0000;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const SM_CONVERTIBLESLATEMODE: i32 = 0x2003;

    #[link(name = "hid")]
    extern "system" {
        fn HidD_GetHidGuid(hid_guid: *mut Guid);
        fn HidD_GetAttributes(hid_device_object: Handle, attributes: *mut HiddAttributes) -> u8;
        fn HidD_GetPreparsedData(
            hid_device_object: Handle,
            preparsed_data: *mut PHidpPreparsedData,
        ) -> u8;
        fn HidD_FreePreparsedData(preparsed_data: PHidpPreparsedData) -> u8;
        fn HidD_FlushQueue(hid_device_object: Handle) -> u8;
        fn HidP_GetCaps(preparsed_data: PHidpPreparsedData, capabilities: *mut HidpCaps) -> u32;
    }

    #[link(name = "setupapi")]
    extern "system" {
        fn SetupDiGetClassDevsW(
            class_guid: *const Guid,
            enumerator: *const u16,
            hwnd_parent: *mut c_void,
            flags: u32,
        ) -> HDevInfo;
        fn SetupDiEnumDeviceInfo(
            device_info_set: HDevInfo,
            member_index: u32,
            device_info_data: *mut SpDevinfoData,
        ) -> i32;
        fn SetupDiGetDeviceInstanceIdW(
            device_info_set: HDevInfo,
            device_info_data: *mut SpDevinfoData,
            device_instance_id: *mut u16,
            device_instance_id_size: u32,
            required_size: *mut u32,
        ) -> i32;
        fn SetupDiEnumDeviceInterfaces(
            device_info_set: HDevInfo,
            device_info_data: *mut c_void,
            interface_class_guid: *const Guid,
            member_index: u32,
            device_interface_data: *mut SpDeviceInterfaceData,
        ) -> i32;
        fn SetupDiGetDeviceInterfaceDetailW(
            device_info_set: HDevInfo,
            device_interface_data: *mut SpDeviceInterfaceData,
            device_interface_detail_data: *mut c_void,
            device_interface_detail_data_size: u32,
            required_size: *mut u32,
            device_info_data: *mut c_void,
        ) -> i32;
        fn SetupDiDestroyDeviceInfoList(device_info_set: HDevInfo) -> i32;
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
        fn ReadFile(
            h_file: Handle,
            lp_buffer: *mut c_void,
            n_number_of_bytes_to_read: u32,
            lp_number_of_bytes_read: *mut u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
        fn WriteFile(
            h_file: Handle,
            lp_buffer: *const c_void,
            n_number_of_bytes_to_write: u32,
            lp_number_of_bytes_written: *mut u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
        fn CreateEventW(
            lp_event_attributes: *mut c_void,
            b_manual_reset: i32,
            b_initial_state: i32,
            lp_name: *const u16,
        ) -> Handle;
        fn ResetEvent(h_event: Handle) -> i32;
        fn SetEvent(h_event: Handle) -> i32;
        fn WaitForSingleObject(h_handle: Handle, dw_milliseconds: u32) -> u32;
        fn WaitForMultipleObjects(
            n_count: u32,
            lp_handles: *const Handle,
            b_wait_all: i32,
            dw_milliseconds: u32,
        ) -> u32;
        fn GetOverlappedResult(
            h_file: Handle,
            lp_overlapped: *mut Overlapped,
            lp_number_of_bytes_transferred: *mut u32,
            b_wait: i32,
        ) -> i32;
        fn CancelIoEx(h_file: Handle, lp_overlapped: *mut Overlapped) -> i32;
        fn CloseHandle(h_object: Handle) -> i32;
        fn GetLastError() -> u32;
        fn GetTickCount() -> u32;
    }

    #[link(name = "user32")]
    extern "system" {
        fn GetLastInputInfo(plii: *mut LastInputInfo) -> i32;
        fn GetSystemMetrics(n_index: i32) -> i32;
    }

    /// RAII guard for SetupAPI `HDEVINFO`.
    struct DevInfoSet(HDevInfo);

    impl DevInfoSet {
        fn is_valid(&self) -> bool {
            !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE
        }
    }

    impl Drop for DevInfoSet {
        fn drop(&mut self) {
            if self.is_valid() {
                unsafe {
                    SetupDiDestroyDeviceInfoList(self.0);
                }
            }
        }
    }

    /// RAII guard for Win32 `HANDLE` (files, HID devices, events).
    struct WinHandle(Handle);

    unsafe impl Send for WinHandle {}

    impl WinHandle {
        fn is_valid(&self) -> bool {
            !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE
        }

        fn create_manual_event() -> Result<Self, String> {
            let h = WinHandle(unsafe { CreateEventW(null_mut(), 1, 0, null()) });
            if h.is_valid() {
                Ok(h)
            } else {
                let err = unsafe { GetLastError() };
                Err(format!("CreateEventW failed (Win32 error {err})"))
            }
        }
    }

    impl Drop for WinHandle {
        fn drop(&mut self) {
            if self.is_valid() {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
    }

    /// RAII guard for `PHIDP_PREPARSED_DATA`.
    struct PreparsedData(PHidpPreparsedData);

    impl Drop for PreparsedData {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    HidD_FreePreparsedData(self.0);
                }
            }
        }
    }

    struct HidDeviceMatch {
        path_w: Vec<u16>,
        caps: HidpCaps,
    }

    /// Enumerate present HID interfaces with zero-access (`desired_access = 0`) metadata probing
    /// and strict VID/PID/UsagePage/Usage filtering. Never opens standard keyboards or COL01.
    fn find_hid_device(
        target_vid: u16,
        target_pid: u16,
        target_usage_page: u16,
        target_usage: u16,
    ) -> Option<HidDeviceMatch> {
        let mut hid_guid = Guid::default();
        unsafe { HidD_GetHidGuid(&mut hid_guid) };

        let dev_info = DevInfoSet(unsafe {
            SetupDiGetClassDevsW(
                &hid_guid,
                null(),
                null_mut(),
                DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
            )
        });
        if !dev_info.is_valid() {
            return None;
        }

        let detail_cb_size = SP_DEVICE_INTERFACE_DETAIL_DATA_W_CB_SIZE;
        for index in 0..4096u32 {
            let mut if_data = SpDeviceInterfaceData::new();
            let ok = unsafe {
                SetupDiEnumDeviceInterfaces(
                    dev_info.0,
                    null_mut(),
                    &hid_guid,
                    index,
                    &mut if_data,
                )
            };
            if ok == 0 {
                break;
            }

            let mut required_size: u32 = 0;
            unsafe {
                SetupDiGetDeviceInterfaceDetailW(
                    dev_info.0,
                    &mut if_data,
                    null_mut(),
                    0,
                    &mut required_size,
                    null_mut(),
                );
            }
            if required_size < detail_cb_size || required_size > 65_536 {
                continue;
            }

            // 4-byte aligned buffer for SP_DEVICE_INTERFACE_DETAIL_DATA_W + DevicePath
            let mut raw_buf = vec![0u32; (required_size as usize + 3) / 4];
            raw_buf[0] = detail_cb_size;

            let ok_detail = unsafe {
                SetupDiGetDeviceInterfaceDetailW(
                    dev_info.0,
                    &mut if_data,
                    raw_buf.as_mut_ptr() as *mut c_void,
                    required_size,
                    null_mut(),
                    null_mut(),
                )
            };
            if ok_detail == 0 {
                continue;
            }

            let max_u16 = (required_size as usize).saturating_sub(4) / 2;
            if max_u16 == 0 {
                continue;
            }
            let path_slice = unsafe {
                std::slice::from_raw_parts(
                    (raw_buf.as_ptr() as *const u8).add(4) as *const u16,
                    max_u16,
                )
            };
            let nul_pos = path_slice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(path_slice.len());
            if nul_pos == 0 {
                continue;
            }
            let mut path_w = Vec::with_capacity(nul_pos + 1);
            path_w.extend_from_slice(&path_slice[..nul_pos]);
            path_w.push(0);

            let path_lower = String::from_utf16_lossy(&path_w[..nul_pos]).to_ascii_lowercase();
            if is_forbidden_hid_path(&path_lower) {
                continue;
            }

            // Metadata-only probe (`dwDesiredAccess = 0`) — never opens an I/O stream on non-matching devices
            let probe = WinHandle(unsafe {
                CreateFileW(
                    path_w.as_ptr(),
                    0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    null_mut(),
                    OPEN_EXISTING,
                    0,
                    null_mut(),
                )
            });
            if !probe.is_valid() {
                continue;
            }

            let mut attrs = HiddAttributes::new();
            if unsafe { HidD_GetAttributes(probe.0, &mut attrs) } == 0 {
                continue;
            }
            if attrs.vendor_id != target_vid || attrs.product_id != target_pid {
                continue;
            }

            let mut pp_ptr: PHidpPreparsedData = null_mut();
            if unsafe { HidD_GetPreparsedData(probe.0, &mut pp_ptr) } == 0 || pp_ptr.is_null() {
                continue;
            }
            let pp = PreparsedData(pp_ptr);

            let mut caps = HidpCaps::default();
            if unsafe { HidP_GetCaps(pp.0, &mut caps) } != HIDP_STATUS_SUCCESS {
                continue;
            }
            if is_forbidden_hid_device(caps.usage_page, caps.usage, &path_lower) {
                continue;
            }
            if caps.usage_page == target_usage_page && caps.usage == target_usage {
                return Some(HidDeviceMatch { path_w, caps });
            }
        }
        None
    }

    fn open_hid_overlapped(path_w: &[u16], desired_access: u32) -> Result<WinHandle, String> {
        let h = WinHandle(unsafe {
            CreateFileW(
                path_w.as_ptr(),
                desired_access,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                null_mut(),
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                null_mut(),
            )
        });
        if h.is_valid() {
            Ok(h)
        } else {
            let err = unsafe { GetLastError() };
            Err(format!("CreateFileW HID open failed (Win32 error {err})"))
        }
    }

    fn overlapped_write_timeout(handle: Handle, buf: &[u8], timeout_ms: u32) -> Result<usize, String> {
        let ev = WinHandle::create_manual_event()?;
        let mut ov = Overlapped::with_event(ev.0);
        let mut written: u32 = 0;
        let ok = unsafe {
            WriteFile(
                handle,
                buf.as_ptr() as *const c_void,
                buf.len() as u32,
                &mut written,
                &mut ov,
            )
        };
        if ok != 0 {
            return Ok(written as usize);
        }
        let err = unsafe { GetLastError() };
        if err != ERROR_IO_PENDING {
            return Err(format!("HID WriteFile failed (Win32 error {err})"));
        }
        let wait = unsafe { WaitForSingleObject(ev.0, timeout_ms) };
        if wait == WAIT_OBJECT_0 {
            let mut transferred: u32 = 0;
            if unsafe { GetOverlappedResult(handle, &mut ov, &mut transferred, 1) } != 0 {
                return Ok(transferred as usize);
            }
            let e = unsafe { GetLastError() };
            return Err(format!("HID WriteFile overlapped failed (Win32 error {e})"));
        }
        // Cancel pending IRP and wait for kernel to finish touching `ov` & `buf` before unwind.
        unsafe {
            CancelIoEx(handle, &mut ov);
            let mut transferred: u32 = 0;
            GetOverlappedResult(handle, &mut ov, &mut transferred, 1);
        }
        Err(format!("HID WriteFile timed out after {timeout_ms}ms"))
    }

    fn overlapped_read_timeout(handle: Handle, buf: &mut [u8], timeout_ms: u32) -> Result<usize, String> {
        let ev = WinHandle::create_manual_event()?;
        let mut ov = Overlapped::with_event(ev.0);
        let mut read_bytes: u32 = 0;
        let ok = unsafe {
            ReadFile(
                handle,
                buf.as_mut_ptr() as *mut c_void,
                buf.len() as u32,
                &mut read_bytes,
                &mut ov,
            )
        };
        if ok != 0 {
            return Ok(read_bytes as usize);
        }
        let err = unsafe { GetLastError() };
        if err != ERROR_IO_PENDING {
            return Err(format!("HID ReadFile failed (Win32 error {err})"));
        }
        let wait = unsafe { WaitForSingleObject(ev.0, timeout_ms) };
        if wait == WAIT_OBJECT_0 {
            let mut transferred: u32 = 0;
            if unsafe { GetOverlappedResult(handle, &mut ov, &mut transferred, 1) } != 0 {
                return Ok(transferred as usize);
            }
            let e = unsafe { GetLastError() };
            return Err(format!("HID ReadFile overlapped failed (Win32 error {e})"));
        }
        // Cancel pending IRP and wait for kernel release of `ov` & `buf`.
        unsafe {
            CancelIoEx(handle, &mut ov);
            let mut transferred: u32 = 0;
            GetOverlappedResult(handle, &mut ov, &mut transferred, 1);
        }
        Err(format!("HID ReadFile timed out after {timeout_ms}ms"))
    }

    pub fn croskblight_set(percent: u8) -> Result<(), String> {
        let dev = find_hid_device(
            CROSKBLIGHT_VID,
            CROSKBLIGHT_PID,
            CROSKBLIGHT_USAGE_PAGE,
            CROSKBLIGHT_USAGE,
        )
        .ok_or_else(|| "croskblight HID device (18D1:0002 UP=FF00) not found".to_string())?;
        let handle = open_hid_overlapped(&dev.path_w, GENERIC_READ | GENERIC_WRITE)?;
        let out_len = (dev.caps.output_report_byte_length as usize).max(3);
        let report = build_kblight_set_report(percent.min(100), out_len);
        overlapped_write_timeout(handle.0, &report, 500)?;
        Ok(())
    }

    pub fn croskblight_get() -> Option<u8> {
        let dev = find_hid_device(
            CROSKBLIGHT_VID,
            CROSKBLIGHT_PID,
            CROSKBLIGHT_USAGE_PAGE,
            CROSKBLIGHT_USAGE,
        )?;
        let handle = open_hid_overlapped(&dev.path_w, GENERIC_READ | GENERIC_WRITE).ok()?;
        unsafe {
            HidD_FlushQueue(handle.0);
        }
        let out_len = (dev.caps.output_report_byte_length as usize).max(3);
        let req = build_kblight_get_report(out_len);
        overlapped_write_timeout(handle.0, &req, 500).ok()?;
        let in_len = (dev.caps.input_report_byte_length as usize).max(2);
        let mut resp = vec![0u8; in_len];
        let n = overlapped_read_timeout(handle.0, &mut resp, 500).ok()?;
        parse_kblight_get_reply(&resp[..n])
    }

    pub fn query_user_idle_ms() -> Option<u64> {
        let mut lii = LastInputInfo::new();
        let ok = unsafe { GetLastInputInfo(&mut lii) };
        if ok == 0 {
            return None;
        }
        let now = unsafe { GetTickCount() };
        Some(compute_idle_ms_u32(now, lii.dw_time))
    }

    static HAS_TABLET_SENSOR: OnceLock<bool> = OnceLock::new();

    /// Probe ACPI PnP devices once for `ACPI\GOOG0006\` (ChromeOS EC tablet-mode switch).
    /// Non-convertible clamshells (e.g. HP Elite Dragonfly Chromebook) lack `GOOG0006` and
    /// return `GetSystemMetrics(SM_CONVERTIBLESLATEMODE) == 0`, so we MUST NOT treat them as tablets.
    pub fn has_tablet_mode_sensor() -> bool {
        *HAS_TABLET_SENSOR.get_or_init(|| {
            let acpi_w: [u16; 5] = [b'A' as u16, b'C' as u16, b'P' as u16, b'I' as u16, 0];
            let dev_info = DevInfoSet(unsafe {
                SetupDiGetClassDevsW(
                    null(),
                    acpi_w.as_ptr(),
                    null_mut(),
                    DIGCF_ALLCLASSES | DIGCF_PRESENT,
                )
            });
            if !dev_info.is_valid() {
                return false;
            }
            let mut buf = vec![0u16; 260];
            for index in 0..4096u32 {
                let mut dev_data = SpDevinfoData::new();
                let ok = unsafe { SetupDiEnumDeviceInfo(dev_info.0, index, &mut dev_data) };
                if ok == 0 {
                    break;
                }
                let mut req_chars: u32 = 0;
                let mut got = unsafe {
                    SetupDiGetDeviceInstanceIdW(
                        dev_info.0,
                        &mut dev_data,
                        buf.as_mut_ptr(),
                        buf.len() as u32,
                        &mut req_chars,
                    )
                };
                if got == 0
                    && unsafe { GetLastError() } == ERROR_INSUFFICIENT_BUFFER
                    && req_chars > 0
                    && req_chars <= 4096
                {
                    buf.resize(req_chars as usize, 0);
                    got = unsafe {
                        SetupDiGetDeviceInstanceIdW(
                            dev_info.0,
                            &mut dev_data,
                            buf.as_mut_ptr(),
                            buf.len() as u32,
                            &mut req_chars,
                        )
                    };
                }
                if got == 0 {
                    continue;
                }
                let nul_pos = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                let inst_id = String::from_utf16_lossy(&buf[..nul_pos]);
                if is_tablet_mode_sensor_instance_id(&inst_id) {
                    return true;
                }
            }
            false
        })
    }

    pub fn is_laptop_mode() -> bool {
        if !has_tablet_mode_sensor() {
            return true;
        }
        unsafe { GetSystemMetrics(SM_CONVERTIBLESLATEMODE) != 0 }
    }

    fn sleep_interruptible(stop: &AtomicBool, total_ms: u64) {
        let mut rem = total_ms;
        while rem > 0 && !stop.load(Ordering::Relaxed) {
            let chunk = rem.min(100);
            thread::sleep(Duration::from_millis(chunk));
            rem -= chunk;
        }
    }

    pub fn spawn_hotkey_listener(
        stop: Arc<AtomicBool>,
        on_event: impl Fn(KbHotkey) + Send + 'static,
    ) {
        thread::spawn(move || {
            let Ok(io_event) = WinHandle::create_manual_event() else {
                return;
            };
            let Ok(stop_event) = WinHandle::create_manual_event() else {
                return;
            };

            while !stop.load(Ordering::Relaxed) {
                let Some(dev) = find_hid_device(
                    CROSKB_REMAPPER_VID,
                    CROSKB_REMAPPER_PID,
                    CROSKB_REMAPPER_USAGE_PAGE,
                    CROSKB_REMAPPER_USAGE,
                ) else {
                    sleep_interruptible(&stop, 2000);
                    continue;
                };

                let Ok(handle) = open_hid_overlapped(&dev.path_w, GENERIC_READ) else {
                    sleep_interruptible(&stop, 1500);
                    continue;
                };

                unsafe {
                    HidD_FlushQueue(handle.0);
                }

                let in_len = (dev.caps.input_report_byte_length as usize).max(2);
                let mut buf = vec![0u8; in_len];
                let mut last_code: u8 = 0;

                'read_loop: while !stop.load(Ordering::Relaxed) {
                    buf.fill(0);
                    unsafe {
                        ResetEvent(io_event.0);
                    }
                    let mut ov = Overlapped::with_event(io_event.0);
                    let mut read_now: u32 = 0;

                    let ok = unsafe {
                        ReadFile(
                            handle.0,
                            buf.as_mut_ptr() as *mut c_void,
                            buf.len() as u32,
                            &mut read_now,
                            &mut ov,
                        )
                    };

                    let n = if ok != 0 {
                        read_now as usize
                    } else {
                        let err = unsafe { GetLastError() };
                        if err != ERROR_IO_PENDING {
                            // Device disconnected / S0ix reset -> close handle & reconnect
                            break 'read_loop;
                        }

                        let handles = [io_event.0, stop_event.0];
                        let transferred = loop {
                            if stop.load(Ordering::Relaxed) {
                                unsafe {
                                    SetEvent(stop_event.0);
                                }
                            }
                            let w = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, 200) };
                            if w == WAIT_OBJECT_0 {
                                let mut got: u32 = 0;
                                if unsafe { GetOverlappedResult(handle.0, &mut ov, &mut got, 1) } != 0 {
                                    break Some(got as usize);
                                } else {
                                    break None;
                                }
                            } else if w == WAIT_OBJECT_0 + 1 {
                                unsafe {
                                    CancelIoEx(handle.0, &mut ov);
                                    let mut got: u32 = 0;
                                    GetOverlappedResult(handle.0, &mut ov, &mut got, 1);
                                }
                                return;
                            } else if w == WAIT_TIMEOUT {
                                if stop.load(Ordering::Relaxed) {
                                    unsafe {
                                        SetEvent(stop_event.0);
                                        CancelIoEx(handle.0, &mut ov);
                                        let mut got: u32 = 0;
                                        GetOverlappedResult(handle.0, &mut ov, &mut got, 1);
                                    }
                                    return;
                                }
                                continue;
                            } else {
                                // WAIT_FAILED -> cancel cleanly and reconnect
                                unsafe {
                                    CancelIoEx(handle.0, &mut ov);
                                    let mut got: u32 = 0;
                                    GetOverlappedResult(handle.0, &mut ov, &mut got, 1);
                                }
                                break None;
                            }
                        };

                        match transferred {
                            Some(got) => got,
                            None => break 'read_loop,
                        }
                    };

                    if n >= 2 && buf[0] == super::KBLT_REPORT_ID {
                        let code = buf[1];
                        if let Some(hk) = parse_hotkey_report(&buf[..n]) {
                            // Edge-trigger Toggle so holding the key doesn't flicker on/off;
                            // allow Up/Down to repeat smoothly while held.
                            if !(code == KBLT_CODE_TOGGLE && last_code == KBLT_CODE_TOGGLE) {
                                on_event(hk);
                            }
                        }
                        last_code = code;
                    }
                }

                // Backoff before re-enumerating after device disconnect/sleep
                sleep_interruptible(&stop, 1000);
            }
        });
    }
}

#[cfg(not(windows))]
mod platform {
    use super::KbHotkey;
    use std::sync::atomic::AtomicBool;
    use std::sync::Arc;

    pub fn croskblight_set(_percent: u8) -> Result<(), String> {
        Err("croskblight HID is only available on Windows".into())
    }

    pub fn croskblight_get() -> Option<u8> {
        None
    }

    pub fn query_user_idle_ms() -> Option<u64> {
        None
    }

    pub fn has_tablet_mode_sensor() -> bool {
        false
    }

    pub fn is_laptop_mode() -> bool {
        true
    }

    pub fn spawn_hotkey_listener(
        _stop: Arc<AtomicBool>,
        _on_event: impl Fn(KbHotkey) + Send + 'static,
    ) {
    }
}

/// Write keyboard backlight brightness (`0..=100`) to `croskblight.sys` via HID Output Report
/// `[0x01, 0x01, percent]`, keeping kernel `DevContext->currentBrightness` and EC in sync.
pub fn croskblight_set(percent: u8) -> Result<(), String> {
    platform::croskblight_set(percent)
}

/// Query cached keyboard backlight brightness (`0..=100`) from `croskblight.sys` via HID
/// `[0x01, 0x00, 0x00]` -> `[0x01, cached_brightness]`.
pub fn croskblight_get() -> Option<u8> {
    platform::croskblight_get()
}

/// Query milliseconds elapsed since last user keyboard/mouse input in the active Windows Session.
pub fn query_user_idle_ms() -> Option<u64> {
    platform::query_user_idle_ms()
}

/// Returns `true` if a present ChromeOS EC tablet-mode sensor (`ACPI\GOOG0006\...`) is detected.
pub fn has_tablet_mode_sensor() -> bool {
    platform::has_tablet_mode_sensor()
}

/// Returns `true` when in clamshell/laptop mode (or when no `ACPI\GOOG0006` tablet-mode sensor exists),
/// `false` only when convertible hardware with `ACPI\GOOG0006` is physically folded into tablet/slate mode.
pub fn is_laptop_mode() -> bool {
    platform::is_laptop_mode()
}

/// Spawn a cancellable overlapped HID listener on `croskbhidremapper` COL02 (`0x18D1:0x0303`,
/// `UsagePage=0x000C`, `Usage=0x0001`). Never opens standard keyboard (`UsagePage=0x0001/0x0006`).
pub fn spawn_hotkey_listener(
    stop: Arc<AtomicBool>,
    on_event: impl Fn(KbHotkey) + Send + 'static,
) {
    platform::spawn_hotkey_listener(stop, on_event);
}

#[cfg(test)]
mod tests {
    use super::ffi_types::*;
    use super::*;
    use std::mem::{align_of, size_of};

    #[test]
    fn verify_win32_x64_hid_abi_sizes() {
        assert_eq!(size_of::<Guid>(), 16);
        assert_eq!(size_of::<SpDeviceInterfaceData>(), 32);
        assert_eq!(align_of::<SpDeviceInterfaceData>(), 8);
        assert_eq!(size_of::<SpDeviceInterfaceDetailDataW>(), 8);
        assert_eq!(SP_DEVICE_INTERFACE_DETAIL_DATA_W_CB_SIZE, 8);
        assert_eq!(size_of::<SpDevinfoData>(), 32);
        assert_eq!(align_of::<SpDevinfoData>(), 8);
        assert_eq!(size_of::<HiddAttributes>(), 12);
        assert_eq!(size_of::<HidpCaps>(), 64);
        assert_eq!(size_of::<Overlapped>(), 32);
        assert_eq!(align_of::<Overlapped>(), 8);
        assert_eq!(size_of::<LastInputInfo>(), 8);

        assert_eq!(SpDeviceInterfaceData::new().cb_size, 32);
        assert_eq!(SpDevinfoData::new().cb_size, 32);
        assert_eq!(HiddAttributes::new().size, 12);
        assert_eq!(LastInputInfo::new().cb_size, 8);
    }

    #[test]
    fn verify_kblight_hid_reports() {
        assert_eq!(build_kblight_set_report(50, 3), vec![0x01, 0x01, 50]);
        assert_eq!(build_kblight_set_report(150, 3), vec![0x01, 0x01, 100]);
        assert_eq!(build_kblight_set_report(0, 4), vec![0x01, 0x01, 0, 0]);
        assert_eq!(build_kblight_get_report(3), vec![0x01, 0x00, 0x00]);
        assert_eq!(parse_kblight_get_reply(&[0x01, 70]), Some(70));
        assert_eq!(parse_kblight_get_reply(&[0x01, 120]), Some(100));
        assert_eq!(parse_kblight_get_reply(&[0x02, 70]), None);
        assert_eq!(parse_kblight_get_reply(&[0x01]), None);
    }

    #[test]
    fn verify_hotkey_decoding_and_keyboard_guard() {
        assert_eq!(parse_hotkey_report(&[0x08, 0x04]), Some(KbHotkey::Up));
        assert_eq!(parse_hotkey_report(&[0x08, 0x08]), Some(KbHotkey::Down));
        assert_eq!(parse_hotkey_report(&[0x08, 0x10]), Some(KbHotkey::Toggle));
        // 3-byte report buffer also works cleanly
        assert_eq!(parse_hotkey_report(&[0x08, 0x04, 0x00]), Some(KbHotkey::Up));
        // Release & unrelated consumer keys ignored
        assert_eq!(parse_hotkey_report(&[0x08, 0x00]), None);
        assert_eq!(parse_hotkey_report(&[0x08, 0x01]), None);
        assert_eq!(parse_hotkey_report(&[0x01, 0x04]), None);
        assert_eq!(parse_hotkey_report(&[0x08]), None);

        // Safety guard against opening standard keyboard / COL01 (including real Dragonfly-WIN path)
        let dragonfly_col01 =
            r"\\?\hid#croskbhidremapper&col01#5&29112990&0&0000#{4d1e55b2-f16f-11cf-88cb-001111000030}\kbd";
        let dragonfly_col02 =
            r"\\?\hid#croskbhidremapper&col02#5&29112990&0&0001#{4d1e55b2-f16f-11cf-88cb-001111000030}";
        assert!(is_forbidden_hid_path(dragonfly_col01));
        assert!(!is_forbidden_hid_path(dragonfly_col02));
        assert!(is_forbidden_hid_device(0x0001, 0x0006, dragonfly_col01));
        assert!(is_forbidden_hid_device(0x000C, 0x0001, dragonfly_col01));
        assert!(!is_forbidden_hid_device(0x000C, 0x0001, dragonfly_col02));
        assert!(is_forbidden_hid_device(0x0001, 0x0006, r"\\?\hid#vid_18d1&pid_0303&col01#123"));
        assert!(is_forbidden_hid_device(0x0001, 0x0006, r"\\?\hid#anything"));
        assert!(is_forbidden_hid_device(0x000C, 0x0001, r"\\?\hid#vid_18d1&pid_0303&col01#123"));
        assert!(!is_forbidden_hid_device(0x000C, 0x0001, r"\\?\hid#vid_18d1&pid_0303&col02#123"));
        assert!(!is_forbidden_hid_device(0xFF00, 0x0001, r"\\?\hid#goog0002#123"));

        // Tablet-mode ACPI sensor detection predicate
        assert!(is_tablet_mode_sensor_instance_id(r"ACPI\GOOG0006\0"));
        assert!(is_tablet_mode_sensor_instance_id(r"acpi\goog0006\5&1234&0"));
        assert!(!is_tablet_mode_sensor_instance_id(r"ACPI\GOOG0004\0"));
        assert!(!is_tablet_mode_sensor_instance_id(r"ACPI\GOOG00060\0"));
    }

    #[test]
    fn verify_dimmed_snapshot_never_poisons_target_and_adopts_dimmed() {
        // Case 1: Local is dimmed, snap.kb_target is None, snap.kblight_pct is 0 -> MUST NOT poison target to 0!
        let mut st = HotkeyBrightnessState::new(60);
        let mut known = true;
        let mut local_dimmed = true;
        apply_kb_snapshot_sync(&mut st, &mut known, &mut local_dimmed, None, Some(0), false);
        assert_eq!(st.target, 60);
        assert!(local_dimmed);

        // Case 2: GUI restarted while daemon is still dimmed (snap_dimmed = true, local_dimmed = false, hw = 0)
        // Must adopt local_dimmed = true AND keep target = 60 (never poisoned by kblight_pct = 0)!
        let mut st2 = HotkeyBrightnessState::new(60);
        let mut known2 = true;
        let mut local_dimmed2 = false;
        apply_kb_snapshot_sync(&mut st2, &mut known2, &mut local_dimmed2, None, Some(0), true);
        assert!(local_dimmed2);
        assert_eq!(st2.target, 60);

        // Case 3: Explicit persisted snap.kb_target IS accepted even while dimmed
        apply_kb_snapshot_sync(&mut st2, &mut known2, &mut local_dimmed2, Some(80), Some(0), true);
        assert_eq!(st2.target, 80);
        assert!(local_dimmed2);

        // Case 4: Not dimmed anywhere & no persisted target -> hardware readout initializes target
        let mut st3 = HotkeyBrightnessState::new(50);
        let mut known3 = false;
        let mut local_dimmed3 = false;
        apply_kb_snapshot_sync(&mut st3, &mut known3, &mut local_dimmed3, None, Some(40), false);
        assert!(known3);
        assert_eq!(st3.target, 40);
        assert!(!local_dimmed3);
    }

    #[test]
    fn verify_idle_tick_wraparound() {
        assert_eq!(compute_idle_ms_u32(10_500, 10_000), 500);
        // 49.7-day u32 wraparound
        assert_eq!(compute_idle_ms_u32(0x0000_0100, 0xFFFF_FF00), 0x200);
        assert_eq!(compute_idle_ms_u32(0, u32::MAX), 1);
        // Tiny negative timer skew clamps to 0 instead of 49.7 days
        assert_eq!(compute_idle_ms_u32(1000, 1005), 0);
    }

    #[test]
    fn verify_hotkey_brightness_state_machine() {
        let mut st = HotkeyBrightnessState::new(0);
        assert_eq!(st.apply(KbHotkey::Toggle), 50); // defaults to 50%
        assert_eq!(st.apply(KbHotkey::Up), 60);
        assert_eq!(st.apply(KbHotkey::Up), 70);
        assert_eq!(st.apply(KbHotkey::Toggle), 0); // remembers 70%
        assert_eq!(st.apply(KbHotkey::Toggle), 70); // restores 70%, never hardcoded 100%
        assert_eq!(st.apply(KbHotkey::Down), 60);
        for _ in 0..10 {
            st.apply(KbHotkey::Down);
        }
        assert_eq!(st.target, 0);
        assert_eq!(st.apply(KbHotkey::Up), 10);
        for _ in 0..15 {
            st.apply(KbHotkey::Up);
        }
        assert_eq!(st.target, 100);
    }

    #[test]
    fn verify_idle_dim_state_machine_and_fade() {
        // target == 0 -> NEVER writes regardless of idle time or tablet mode
        assert_eq!(evaluate_idle_dim(15, 0, 60_000, true, false), IdleDimAction::NoOp);
        assert_eq!(evaluate_idle_dim(15, 0, 0, false, false), IdleDimAction::NoOp);
        assert_eq!(evaluate_idle_dim(15, 0, 0, true, true), IdleDimAction::ClearDimmedNoWrite);

        // idle_sec == 0 (disabled) -> ZERO writes unless recovering from dimmed state
        assert_eq!(evaluate_idle_dim(0, 50, 999_999, true, false), IdleDimAction::NoOp);
        assert_eq!(evaluate_idle_dim(0, 50, 999_999, false, false), IdleDimAction::NoOp);
        assert_eq!(evaluate_idle_dim(0, 40, 0, true, true), IdleDimAction::FadeToTarget(40));

        // Active auto-dim: dims at threshold, restores to exact target (40%, not 100%)
        assert_eq!(evaluate_idle_dim(15, 40, 14_999, true, false), IdleDimAction::NoOp);
        assert_eq!(evaluate_idle_dim(15, 40, 15_000, true, false), IdleDimAction::FadeToZero);
        assert_eq!(evaluate_idle_dim(15, 40, 25_000, true, true), IdleDimAction::NoOp);
        assert_eq!(evaluate_idle_dim(15, 40, 100, true, true), IdleDimAction::FadeToTarget(40));

        // Tablet mode dims immediately even when idle_ms == 0, restores on returning to laptop mode
        assert_eq!(evaluate_idle_dim(30, 60, 0, false, false), IdleDimAction::FadeToZero);
        assert_eq!(evaluate_idle_dim(30, 60, 0, false, true), IdleDimAction::NoOp);
        assert_eq!(evaluate_idle_dim(30, 60, 0, true, true), IdleDimAction::FadeToTarget(60));

        // Smooth 5-step fades
        assert_eq!(compute_fade_steps(50, 0, 5), vec![40, 30, 20, 10, 0]);
        assert_eq!(compute_fade_steps(0, 50, 5), vec![10, 20, 30, 40, 50]);
        assert_eq!(compute_fade_steps(0, 30, 5), vec![6, 12, 18, 24, 30]);
    }
}
