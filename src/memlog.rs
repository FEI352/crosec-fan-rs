//! Lightweight memory logger.
//!
//! Appends one line every 30 s to `<config dir>/logs/mem.log` with the process
//! working set, private bytes, peak working set, handle count and thread count.
//! Enabled by `mem_log_enabled` in config.toml (default on).

use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use crosec_fan::config::Config;

/// Whether the logger writes lines (toggled from Settings).
pub static ENABLED: AtomicBool = AtomicBool::new(true);

/// Extra per-sample context set by the GUI (active page, font preset, scale, window size).
static CONTEXT: Mutex<String> = Mutex::new(String::new());

pub fn set_context(text: String) {
    if let Ok(mut guard) = CONTEXT.lock() {
        *guard = text;
    }
}

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn log_dir() -> PathBuf {
    Config::data_dir().join("logs")
}

pub fn log_path() -> PathBuf {
    log_dir().join("mem.log")
}

/// Spawn the background logger thread. `mode` is "gui" or "tray".
pub fn spawn(mode: &'static str) {
    thread::spawn(move || loop {
        thread::sleep(Duration::from_secs(30));
        if ENABLED.load(Ordering::Relaxed) {
            let _ = write_line(mode);
        }
    });
}

fn write_line(mode: &str) -> std::io::Result<()> {
    let dir = log_dir();
    fs::create_dir_all(&dir)?;
    let line = format!("{}\n", sample_line(mode));
    let mut file = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(dir.join("mem.log"))?;
    file.write_all(line.as_bytes())
}

/// One log line: local time, mode, pid, ws/private/peak (MiB), handles, threads.
#[must_use]
pub fn sample_line(mode: &str) -> String {
    let (ws, private, peak) = memory_mib();
    let (handles, threads) = handle_and_thread_counts();
    let context = CONTEXT.lock().map(|g| g.clone()).unwrap_or_default();
    format!(
        "{} mode={} pid={} ws={:.1}MB private={:.1}MB peak_ws={:.1}MB handles={} threads={}{}",
        local_timestamp(),
        mode,
        std::process::id(),
        ws,
        private,
        peak,
        handles,
        threads,
        if context.is_empty() { String::new() } else { format!(" {}", context) }
    )
}

#[cfg(windows)]
mod sys {
    use std::ffi::c_void;

    #[repr(C)]
    pub struct ProcessMemoryCounters {
        pub cb: u32,
        pub page_fault_count: u32,
        pub peak_working_set_size: usize,
        pub working_set_size: usize,
        pub quota_peak_paged_pool_usage: usize,
        pub quota_paged_pool_usage: usize,
        pub quota_peak_non_paged_pool_usage: usize,
        pub quota_non_paged_pool_usage: usize,
        pub pagefile_usage: usize,
        pub peak_pagefile_usage: usize,
    }

    #[repr(C)]
    pub struct SystemTime {
        pub year: u16,
        pub month: u16,
        pub day_of_week: u16,
        pub day: u16,
        pub hour: u16,
        pub minute: u16,
        pub second: u16,
        pub milliseconds: u16,
    }

    #[repr(C)]
    struct ThreadEntry32 {
        dw_size: u32,
        cnt_usage: u32,
        th32_thread_id: u32,
        th32_owner_process_id: u32,
        tp_base_pri: i32,
        tp_delta_pri: i32,
        dw_flags: u32,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetCurrentProcess() -> *mut c_void;
        fn GetProcessHandleCount(handle: *mut c_void, count: *mut u32) -> i32;
        fn GetLocalTime(time: *mut SystemTime);
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Thread32First(snapshot: *mut c_void, entry: *mut ThreadEntry32) -> i32;
        fn Thread32Next(snapshot: *mut c_void, entry: *mut ThreadEntry32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    #[link(name = "psapi")]
    extern "system" {
        fn GetProcessMemoryInfo(
            process: *mut c_void,
            counters: *mut ProcessMemoryCounters,
            cb: u32,
        ) -> i32;
    }

    pub fn memory_bytes() -> (usize, usize, usize) {
        let mut counters = ProcessMemoryCounters {
            cb: std::mem::size_of::<ProcessMemoryCounters>() as u32,
            page_fault_count: 0,
            peak_working_set_size: 0,
            working_set_size: 0,
            quota_peak_paged_pool_usage: 0,
            quota_paged_pool_usage: 0,
            quota_peak_non_paged_pool_usage: 0,
            quota_non_paged_pool_usage: 0,
            pagefile_usage: 0,
            peak_pagefile_usage: 0,
        };
        // SAFETY: valid output struct with cb set; GetCurrentProcess is a pseudo handle.
        let ok = unsafe { GetProcessMemoryInfo(GetCurrentProcess(), &mut counters, counters.cb) };
        if ok == 0 {
            return (0, 0, 0);
        }
        (
            counters.working_set_size,
            counters.pagefile_usage,
            counters.peak_working_set_size,
        )
    }

    pub fn handle_count() -> u32 {
        let mut count = 0u32;
        // SAFETY: valid out pointer.
        unsafe { GetProcessHandleCount(GetCurrentProcess(), &mut count) };
        count
    }

    pub fn thread_count() -> u32 {
        const TH32CS_SNAPTHREAD: u32 = 0x0000_0004;
        // SAFETY: snapshot handle is closed below; Thread32First/Next fill the struct.
        unsafe {
            let snapshot = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0);
            if snapshot.is_null() || snapshot as isize == -1 {
                return 0;
            }
            let pid = std::process::id() as u32;
            let mut entry = ThreadEntry32 {
                dw_size: std::mem::size_of::<ThreadEntry32>() as u32,
                cnt_usage: 0,
                th32_thread_id: 0,
                th32_owner_process_id: 0,
                tp_base_pri: 0,
                tp_delta_pri: 0,
                dw_flags: 0,
            };
            let mut count = 0u32;
            if Thread32First(snapshot, &mut entry) != 0 {
                loop {
                    if entry.th32_owner_process_id == pid {
                        count += 1;
                    }
                    if Thread32Next(snapshot, &mut entry) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(snapshot);
            count
        }
    }

    pub fn timestamp() -> String {
        let mut st = SystemTime {
            year: 0,
            month: 0,
            day_of_week: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            milliseconds: 0,
        };
        // SAFETY: valid out pointer.
        unsafe { GetLocalTime(&mut st) };
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            st.year, st.month, st.day, st.hour, st.minute, st.second
        )
    }
}

#[cfg(windows)]
fn memory_mib() -> (f32, f32, f32) {
    let (ws, private, peak) = sys::memory_bytes();
    (
        ws as f32 / 1_048_576.0,
        private as f32 / 1_048_576.0,
        peak as f32 / 1_048_576.0,
    )
}

#[cfg(windows)]
fn handle_and_thread_counts() -> (u32, u32) {
    (sys::handle_count(), sys::thread_count())
}

#[cfg(windows)]
fn local_timestamp() -> String {
    sys::timestamp()
}

#[cfg(not(windows))]
fn memory_mib() -> (f32, f32, f32) {
    (0.0, 0.0, 0.0)
}

#[cfg(not(windows))]
fn handle_and_thread_counts() -> (u32, u32) {
    (0, 0)
}

#[cfg(not(windows))]
fn local_timestamp() -> String {
    String::from("1970-01-01 00:00:00")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_line_has_expected_fields() {
        let line = sample_line("gui");
        assert!(line.contains("mode=gui"), "{line}");
        assert!(line.contains("ws="), "{line}");
        assert!(line.contains("private="), "{line}");
        assert!(line.contains("handles="), "{line}");
        assert!(line.contains("threads="), "{line}");
    }
}
