#![cfg(windows)]

use crate::run_daemon_loop;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};

type ServiceStatusHandle = *mut c_void;

const SERVICE_WIN32_OWN_PROCESS: u32 = 0x0000_0010;
const SERVICE_STOPPED: u32 = 1;
const SERVICE_START_PENDING: u32 = 2;
const SERVICE_STOP_PENDING: u32 = 3;
const SERVICE_RUNNING: u32 = 4;

const SERVICE_ACCEPT_STOP: u32 = 0x0000_0001;
const SERVICE_ACCEPT_SHUTDOWN: u32 = 0x0000_0004;
const SERVICE_ACCEPT_POWEREVENT: u32 = 0x0000_0040;

const SERVICE_CONTROL_STOP: u32 = 1;
const SERVICE_CONTROL_INTERROGATE: u32 = 4;
const SERVICE_CONTROL_SHUTDOWN: u32 = 5;
const SERVICE_CONTROL_POWEREVENT: u32 = 13;

const PBT_APMRESUMEAUTOMATIC: u32 = 0x0012;
const PBT_APMRESUMESUSPEND: u32 = 0x0007;

const NO_ERROR: u32 = 0;

#[repr(C)]
struct ServiceStatus {
    dw_service_type: u32,
    dw_current_state: u32,
    dw_controls_accepted: u32,
    dw_win32_exit_code: u32,
    dw_service_specific_exit_code: u32,
    dw_check_point: u32,
    dw_wait_hint: u32,
}

#[repr(C)]
struct ServiceTableEntryW {
    lp_service_name: *const u16,
    lp_service_proc: Option<extern "system" fn(u32, *mut *mut u16)>,
}

#[link(name = "advapi32")]
extern "system" {
    fn StartServiceCtrlDispatcherW(lp_service_start_table: *const ServiceTableEntryW) -> i32;
    fn RegisterServiceCtrlHandlerExW(
        lp_service_name: *const u16,
        lp_handler_proc: extern "system" fn(u32, u32, *mut c_void, *mut c_void) -> u32,
        lp_context: *mut c_void,
    ) -> ServiceStatusHandle;
    fn SetServiceStatus(h_service_status: ServiceStatusHandle, lp_service_status: *mut ServiceStatus) -> i32;
}

struct ServiceGlobals {
    cfg_path: PathBuf,
    stop: Arc<AtomicBool>,
    resync: Arc<AtomicBool>,
}

static GLOBALS: OnceLock<ServiceGlobals> = OnceLock::new();
static mut STATUS_HANDLE: ServiceStatusHandle = std::ptr::null_mut();

fn set_status(state: u32, accept: u32) {
    let mut st = ServiceStatus {
        dw_service_type: SERVICE_WIN32_OWN_PROCESS,
        dw_current_state: state,
        dw_controls_accepted: accept,
        dw_win32_exit_code: 0,
        dw_service_specific_exit_code: 0,
        dw_check_point: 0,
        dw_wait_hint: if state == SERVICE_START_PENDING || state == SERVICE_STOP_PENDING { 3000 } else { 0 },
    };
    unsafe {
        if !STATUS_HANDLE.is_null() {
            SetServiceStatus(STATUS_HANDLE, &mut st);
        }
    }
}

extern "system" fn ctrl_handler(control: u32, event_type: u32, _event_data: *mut c_void, _ctx: *mut c_void) -> u32 {
    match control {
        SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
            set_status(SERVICE_STOP_PENDING, 0);
            if let Some(g) = GLOBALS.get() {
                g.stop.store(true, Ordering::SeqCst);
            }
            NO_ERROR
        }
        SERVICE_CONTROL_POWEREVENT => {
            if matches!(event_type, PBT_APMRESUMEAUTOMATIC | PBT_APMRESUMESUSPEND) {
                if let Some(g) = GLOBALS.get() {
                    g.resync.store(true, Ordering::SeqCst);
                }
            }
            NO_ERROR
        }
        SERVICE_CONTROL_INTERROGATE => NO_ERROR,
        _ => NO_ERROR,
    }
}

extern "system" fn service_main(_argc: u32, _argv: *mut *mut u16) {
    let name_w: Vec<u16> = "CrosEcFan".encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        STATUS_HANDLE = RegisterServiceCtrlHandlerExW(name_w.as_ptr(), ctrl_handler, std::ptr::null_mut());
    }
    set_status(SERVICE_START_PENDING, 0);
    set_status(
        SERVICE_RUNNING,
        SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN | SERVICE_ACCEPT_POWEREVENT,
    );

    if let Some(g) = GLOBALS.get() {
        run_daemon_loop(g.cfg_path.clone(), g.stop.clone(), g.resync.clone());
    }

    set_status(SERVICE_STOPPED, 0);
}

pub fn run_windows_service(cfg_path: PathBuf) -> Result<(), String> {
    let _ = GLOBALS.set(ServiceGlobals {
        cfg_path,
        stop: Arc::new(AtomicBool::new(false)),
        resync: Arc::new(AtomicBool::new(false)),
    });
    let name_w: Vec<u16> = "CrosEcFan".encode_utf16().chain(std::iter::once(0)).collect();
    let table = [
        ServiceTableEntryW {
            lp_service_name: name_w.as_ptr(),
            lp_service_proc: Some(service_main),
        },
        ServiceTableEntryW {
            lp_service_name: std::ptr::null(),
            lp_service_proc: None,
        },
    ];
    let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    if ok == 0 {
        return Err("StartServiceCtrlDispatcherW failed (use `crosec-fan daemon` when running interactively)".into());
    }
    Ok(())
}
