use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Arc, Mutex};

pub const APP_WINDOW_TITLE: &str = "Chrultrabook Tools";

pub const ICON_128_RGBA: &[u8] = include_bytes!("../assets/icon_128x128.rgba");
pub const ICON_32_RGBA: &[u8] = include_bytes!("../assets/icon_32x32.rgba");

pub fn app_icon_rgba_128() -> Vec<u8> {
    ICON_128_RGBA.to_vec()
}

#[derive(Clone)]
pub struct TrayController {
    pub want_quit: Arc<AtomicBool>,
    pub window_visible: Arc<AtomicBool>,
    pub is_english: Arc<AtomicBool>,
    pub theme_pref: Arc<AtomicU8>, // 0=system, 1=light, 2=dark
    pub active_mode: Arc<Mutex<String>>,
    pub tooltip: Arc<Mutex<String>>,
    pub pending_mode: Arc<Mutex<Option<String>>>,
}

impl TrayController {
    pub fn new(start_visible: bool, is_en: bool) -> Self {
        Self {
            want_quit: Arc::new(AtomicBool::new(false)),
            window_visible: Arc::new(AtomicBool::new(start_visible)),
            is_english: Arc::new(AtomicBool::new(is_en)),
            theme_pref: Arc::new(AtomicU8::new(0)),
            active_mode: Arc::new(Mutex::new("curve".into())),
            tooltip: Arc::new(Mutex::new("Chrultrabook Tools".into())),
            pending_mode: Arc::new(Mutex::new(None)),
        }
    }

    pub fn set_english(&self, en: bool) {
        self.is_english.store(en, Ordering::Relaxed);
    }

    pub fn set_theme_pref(&self, code: u8) {
        self.theme_pref.store(code, Ordering::Relaxed);
    }

    pub fn set_active_mode(&self, m: &str) {
        if let Ok(mut g) = self.active_mode.lock() { *g = m.to_string(); }
    }

    pub fn set_tooltip(&self, text: &str) {
        if let Ok(mut g) = self.tooltip.lock() {
            *g = text.to_string();
        }
    }
}

#[cfg(windows)]
pub mod platform {
    use super::{TrayController, APP_WINDOW_TITLE, ICON_32_RGBA};
    use crosec_fan::ipc::{ipc_call, read_token, IpcRequest};
    use eframe::egui;
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::sync::atomic::Ordering;
    use std::sync::OnceLock;
    use std::thread;

    type HWnd = *mut c_void;
    type HIcon = *mut c_void;
    type HMenu = *mut c_void;
    type HInstance = *mut c_void;

    const WM_USER: u32 = 0x0400;
    const WM_TRAY: u32 = WM_USER + 1;
    const WM_SETICON: u32 = 0x0080;
    const WM_TIMER: u32 = 0x0113;
    const WM_COMMAND: u32 = 0x0111;
    const WM_DESTROY: u32 = 0x0002;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_LBUTTONDBLCLK: u32 = 0x0203;
    const WM_RBUTTONUP: u32 = 0x0205;

    const ICON_SMALL: usize = 0;
    const ICON_BIG: usize = 1;
    const IMAGE_ICON: u32 = 1;
    const LR_DEFAULTCOLOR: u32 = 0x0000;
    const DWMWA_USE_IMMERSIVE_DARK_MODE: u32 = 20;
    const DWMWA_CAPTION_COLOR: u32 = 35;

    const NIM_ADD: u32 = 0x0000_0000;
    const NIM_MODIFY: u32 = 0x0000_0001;
    const NIM_DELETE: u32 = 0x0000_0002;
    const NIF_MESSAGE: u32 = 0x0000_0001;
    const NIF_ICON: u32 = 0x0000_0002;
    const NIF_TIP: u32 = 0x0000_0004;

    const MF_STRING: u32 = 0x0000_0000;
    const MF_SEPARATOR: u32 = 0x0000_0800;
    const MF_CHECKED: u32 = 0x0000_0008;
    const TPM_RIGHTALIGN: u32 = 0x0008;
    const TPM_BOTTOMALIGN: u32 = 0x0020;

    const SW_HIDE: i32 = 0;
    const SW_SHOW: i32 = 5;
    const SW_RESTORE: i32 = 9;

    const ID_OPEN: usize = 1001;
    const ID_MODE_AUTO: usize = 1002;
    const ID_MODE_CURVE: usize = 1003;
    const ID_MODE_MAX: usize = 1004;
    const ID_MODE_OFF: usize = 1005;
    const ID_QUIT: usize = 1099;

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Msg {
        hwnd: HWnd,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: Point,
    }

    #[repr(C)]
    struct WndClassW {
        style: u32,
        lpfn_wnd_proc: extern "system" fn(HWnd, u32, usize, isize) -> isize,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: HInstance,
        h_icon: HIcon,
        h_cursor: *mut c_void,
        hbr_background: *mut c_void,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
    }

    #[repr(C)]
    struct NotifyIconDataW {
        cb_size: u32,
        hwnd: HWnd,
        u_id: u32,
        u_flags: u32,
        u_callback_message: u32,
        h_icon: HIcon,
        sz_tip: [u16; 128],
        dw_state: u32,
        dw_state_mask: u32,
        sz_info: [u16; 256],
        u_timeout_or_version: u32,
        sz_info_title: [u16; 64],
        dw_info_flags: u32,
        guid_item: [u8; 16],
        h_balloon_icon: HIcon,
    }

    impl NotifyIconDataW {
        fn zeroed(hwnd: HWnd, u_id: u32) -> Self {
            Self {
                cb_size: size_of::<Self>() as u32,
                hwnd,
                u_id,
                u_flags: 0,
                u_callback_message: 0,
                h_icon: std::ptr::null_mut(),
                sz_tip: [0u16; 128],
                dw_state: 0,
                dw_state_mask: 0,
                sz_info: [0u16; 256],
                u_timeout_or_version: 0,
                sz_info_title: [0u16; 64],
                dw_info_flags: 0,
                guid_item: [0u8; 16],
                h_balloon_icon: std::ptr::null_mut(),
            }
        }
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassW(wc: *const WndClassW) -> u16;
        fn CreateWindowExW(
            ex_style: u32, class_name: *const u16, window_name: *const u16, style: u32,
            x: i32, y: i32, w: i32, h: i32, parent: HWnd, menu: HMenu, inst: HInstance, param: *mut c_void,
        ) -> HWnd;
        fn DefWindowProcW(hwnd: HWnd, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn SendMessageW(hwnd: HWnd, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn GetMessageW(msg: *mut Msg, hwnd: HWnd, min: u32, max: u32) -> i32;
        fn TranslateMessage(msg: *const Msg) -> i32;
        fn DispatchMessageW(msg: *const Msg) -> isize;
        fn PostQuitMessage(code: i32);
        fn CreatePopupMenu() -> HMenu;
        fn AppendMenuW(menu: HMenu, flags: u32, id: usize, text: *const u16) -> i32;
        fn TrackPopupMenu(menu: HMenu, flags: u32, x: i32, y: i32, res: i32, hwnd: HWnd, rect: *const c_void) -> i32;
        fn DestroyMenu(menu: HMenu) -> i32;
        fn GetCursorPos(pt: *mut Point) -> i32;
        fn SetForegroundWindow(hwnd: HWnd) -> i32;
        fn FindWindowW(class_name: *const u16, window_name: *const u16) -> HWnd;
        fn ShowWindow(hwnd: HWnd, cmd: i32) -> i32;
        fn IsWindowVisible(hwnd: HWnd) -> i32;
        fn SetTimer(hwnd: HWnd, id: usize, elapse: u32, func: *const c_void) -> usize;
        fn LoadImageW(inst: HInstance, name: *const u16, img_type: u32, cx: i32, cy: i32, flags: u32) -> HIcon;
        fn CreateIcon(inst: HInstance, w: i32, h: i32, planes: u8, bpp: u8, and_bits: *const u8, xor_bits: *const u8) -> HIcon;
        fn DestroyIcon(icon: HIcon) -> i32;
    }

    #[link(name = "dwmapi")]
    extern "system" {
        fn DwmSetWindowAttribute(hwnd: HWnd, attr: u32, pv_attr: *const c_void, cb_attr: u32) -> i32;
    }

    #[link(name = "advapi32")]
    extern "system" {
        fn RegGetValueW(
            hkey: isize,
            lp_sub_key: *const u16,
            lp_value: *const u16,
            dw_flags: u32,
            pdw_type: *mut u32,
            pv_data: *mut c_void,
            pcb_data: *mut u32,
        ) -> i32;
    }

    const HKEY_CURRENT_USER: isize = -2147483647isize; // 0x80000001
    const RRF_RT_REG_DWORD: u32 = 0x0000_0010;

    /// Zero-subprocess Win32 check of Windows AppsUseLightTheme (follows AutoDarkMode in real time!).
    pub fn query_system_dark_mode() -> bool {
        let sub = to_w(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
        let val = to_w("AppsUseLightTheme");
        let mut data: u32 = 0;
        let mut sz: u32 = size_of::<u32>() as u32;
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                sub.as_ptr(),
                val.as_ptr(),
                RRF_RT_REG_DWORD,
                std::ptr::null_mut(),
                &mut data as *mut u32 as *mut c_void,
                &mut sz,
            )
        };
        if rc == 0 {
            data == 0 // 0 = Dark, 1 = Light
        } else {
            true
        }
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> HInstance;
        fn LoadLibraryW(name: *const u16) -> HInstance;
        fn GetProcAddress(module: HInstance, proc_name: *const u8) -> *mut c_void;
    }

    /// Opts the process Win32 HMENU / TrackPopupMenu into Windows 10/11 native Dark/Light Mode
    /// via uxtheme.dll ordinals #135 (SetPreferredAppMode) and #136 (FlushMenuThemes).
    pub fn apply_win11_menu_theme(pref: u8) {
        // PreferredAppMode: 1 = AllowDark (follows Windows system), 2 = ForceDark, 3 = ForceLight
        let app_mode: i32 = match pref {
            1 => 3, // Light -> ForceLight
            2 => 2, // Dark  -> ForceDark
            _ => 1, // System -> AllowDark (automatically matches Windows Dark/Light)
        };
        unsafe {
            let dll = to_w("uxtheme.dll");
            let hmod = LoadLibraryW(dll.as_ptr());
            if hmod.is_null() { return; }
            let p_set = GetProcAddress(hmod, 135usize as *const u8);
            let p_flush = GetProcAddress(hmod, 136usize as *const u8);
            if !p_set.is_null() {
                let set_fn: extern "system" fn(i32) -> i32 = std::mem::transmute(p_set);
                let _ = set_fn(app_mode);
            }
            if !p_flush.is_null() {
                let flush_fn: extern "system" fn() = std::mem::transmute(p_flush);
                flush_fn();
            }
        }
    }

    #[link(name = "shell32")]
    extern "system" {
        fn Shell_NotifyIconW(dw_message: u32, lp_data: *mut NotifyIconDataW) -> i32;
    }

    fn to_w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn load_embedded_icon(size: i32) -> HIcon {
        unsafe {
            let inst = GetModuleHandleW(std::ptr::null());
            let h = LoadImageW(inst, 1usize as *const u16, IMAGE_ICON, size, size, LR_DEFAULTCOLOR);
            if !h.is_null() {
                return h;
            }
            let mut xor_bgra = vec![0u8; 32 * 32 * 4];
            let mut and_mask = vec![0u8; 32 * 4];
            for y in 0..32usize {
                for x in 0..32usize {
                    let s = (y * 32 + x) * 4;
                    xor_bgra[s] = ICON_32_RGBA[s + 2];
                    xor_bgra[s + 1] = ICON_32_RGBA[s + 1];
                    xor_bgra[s + 2] = ICON_32_RGBA[s];
                    xor_bgra[s + 3] = ICON_32_RGBA[s + 3];
                    if ICON_32_RGBA[s + 3] < 128 {
                        and_mask[y * 4 + (x / 8)] |= 0x80 >> (x % 8);
                    }
                }
            }
            CreateIcon(inst, 32, 32, 1, 32, and_mask.as_ptr(), xor_bgra.as_ptr())
        }
    }

    /// Windows 11 dynamic Light/Dark titlebar matching canvas + crisp PE resource taskbar/titlebar icons.
    pub fn apply_win11_window_chrome(is_dark: bool, set_icons: bool) -> bool {
        let title_w = to_w(APP_WINDOW_TITLE);
        unsafe {
            let hwnd = FindWindowW(std::ptr::null(), title_w.as_ptr());
            if hwnd.is_null() {
                return false;
            }
            let dark: u32 = if is_dark { 1 } else { 0 };
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark as *const u32 as *const c_void,
                size_of::<u32>() as u32,
            );
            // COLORREF is 0x00BBGGRR: Dark #111214 -> 0x00141211 | Light #F7F7F8 -> 0x00F8F7F7
            let caption_col: u32 = if is_dark { 0x0014_1211 } else { 0x00F8_F7F7 };
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_COLOR,
                &caption_col as *const u32 as *const c_void,
                size_of::<u32>() as u32,
            );
            if set_icons {
                let big = load_embedded_icon(48);
                let small = load_embedded_icon(16);
                if !big.is_null() {
                    SendMessageW(hwnd, WM_SETICON, ICON_BIG, big as isize);
                }
                if !small.is_null() {
                    SendMessageW(hwnd, WM_SETICON, ICON_SMALL, small as isize);
                }
            }
            true
        }
    }

    /// Starts the GUI process on demand (used by the thin tray-only process).
    pub fn spawn_gui_process() {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).spawn();
        }
    }

    /// Starts the thin tray-only process if it is not already running (the new
    /// process exits immediately when the per-session mutex is already held).
    pub fn spawn_tray_only() {
        if let Ok(exe) = std::env::current_exe() {
            let _ = std::process::Command::new(exe).arg("--tray").spawn();
        }
    }

    /// Single-instance guard for the tray-only process: a per-session named mutex.
    pub fn try_acquire_tray_instance() -> bool {
        use std::sync::OnceLock;
        static HANDLE: OnceLock<usize> = OnceLock::new();
        const ERROR_ALREADY_EXISTS: u32 = 183;
        #[link(name = "kernel32")]
        extern "system" {
            fn CreateMutexW(attrs: *const c_void, initial: i32, name: *const u16) -> *mut c_void;
            fn GetLastError() -> u32;
        }
        let name = to_w("Local\\CrosEcToolsTraySingleton");
        let h = unsafe { CreateMutexW(std::ptr::null(), 0, name.as_ptr()) };
        if h.is_null() {
            return false;
        }
        let already = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
        let _ = HANDLE.set(h as usize);
        !already
    }

    /// Shows the GUI window. In tray-only mode (no egui context) the GUI process
    /// is started on demand instead of keeping eframe/wgpu resident.
    pub fn show_app_window(egui_ctx: Option<&egui::Context>, ctrl: &TrayController) {
        let title_w = to_w(APP_WINDOW_TITLE);
        let hwnd = unsafe { FindWindowW(std::ptr::null(), title_w.as_ptr()) };
        if !hwnd.is_null() {
            unsafe {
                ShowWindow(hwnd, SW_SHOW);
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
            }
            ctrl.window_visible.store(true, Ordering::SeqCst);
            if let Some(ctx) = egui_ctx {
                ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                ctx.request_repaint();
            }
            return;
        }
        if egui_ctx.is_none() {
            spawn_gui_process();
            return;
        }
        ctrl.window_visible.store(true, Ordering::SeqCst);
        if let Some(ctx) = egui_ctx {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            ctx.request_repaint();
        }
    }

    pub fn hide_app_window(egui_ctx: Option<&egui::Context>, ctrl: &TrayController) {
        ctrl.window_visible.store(false, Ordering::SeqCst);
        let title_w = to_w(APP_WINDOW_TITLE);
        unsafe {
            let hwnd = FindWindowW(std::ptr::null(), title_w.as_ptr());
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_HIDE);
            }
        }
        if let Some(ctx) = egui_ctx {
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        }
    }

    struct TrayThreadState {
        ctrl: TrayController,
        egui_ctx: Option<egui::Context>,
        icon: HIcon,
    }

    unsafe impl Send for TrayThreadState {}
    unsafe impl Sync for TrayThreadState {}
    static TRAY_STATE: OnceLock<TrayThreadState> = OnceLock::new();

    fn fill_tip(buf: &mut [u16; 128], text: &str) {
        buf.fill(0);
        for (i, ch) in text.encode_utf16().take(127).enumerate() {
            buf[i] = ch;
        }
    }

    fn update_tray_tooltip(hwnd: HWnd, st: &TrayThreadState) {
        let tip = st.ctrl.tooltip.lock().map(|g| g.clone()).unwrap_or_default();
        let mut nid = NotifyIconDataW::zeroed(hwnd, 1);
        nid.u_flags = NIF_TIP;
        nid.u_callback_message = WM_TRAY;
        nid.h_icon = st.icon;
        fill_tip(&mut nid.sz_tip, &tip);
        unsafe { Shell_NotifyIconW(NIM_MODIFY, &mut nid) };
    }

    extern "system" fn tray_wnd_proc(hwnd: HWnd, msg: u32, wparam: usize, lparam: isize) -> isize {
        let Some(st) = TRAY_STATE.get() else {
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        };
        match msg {
            WM_TRAY => {
                let ev = (lparam as u32) & 0xFFFF;
                if ev == WM_LBUTTONUP || ev == WM_LBUTTONDBLCLK {
                    let title_w = to_w(APP_WINDOW_TITLE);
                    let visible = unsafe {
                        let app_hwnd = FindWindowW(std::ptr::null(), title_w.as_ptr());
                        !app_hwnd.is_null() && IsWindowVisible(app_hwnd) != 0
                    };
                    if visible {
                        hide_app_window(st.egui_ctx.as_ref(), &st.ctrl);
                    } else {
                        show_app_window(st.egui_ctx.as_ref(), &st.ctrl);
                    }
                } else if ev == WM_RBUTTONUP {
                    apply_win11_menu_theme(st.ctrl.theme_pref.load(Ordering::Relaxed));
                    let en = st.ctrl.is_english.load(Ordering::Relaxed);
                    let cur_m = st.ctrl.active_mode.lock().map(|g| g.clone()).unwrap_or_default();
                    let flag_for = |m: &str| if cur_m.eq_ignore_ascii_case(m) { MF_STRING | MF_CHECKED } else { MF_STRING };
                    unsafe {
                        let menu = CreatePopupMenu();
                        let s_open = to_w(if en { "Open Chrultrabook Tools" } else { "打开主窗口" });
                        let s_curve = to_w(if en { "Fan: Custom Curve" } else { "风扇：自定义曲线" });
                        let s_auto = to_w(if en { "Fan: EC Auto" } else { "风扇：自动温控" });
                        let s_max = to_w(if en { "Fan: Max (100%)" } else { "风扇：全速运转" });
                        let s_off = to_w(if en { "Fan: Off" } else { "风扇：停转静音" });
                        let s_quit = to_w(if en { "Exit Tray (Keep Service)" } else { "退出托盘界面" });
                        AppendMenuW(menu, MF_STRING, ID_OPEN, s_open.as_ptr());
                        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                        AppendMenuW(menu, flag_for("curve"), ID_MODE_CURVE, s_curve.as_ptr());
                        AppendMenuW(menu, flag_for("auto"), ID_MODE_AUTO, s_auto.as_ptr());
                        AppendMenuW(menu, flag_for("max"), ID_MODE_MAX, s_max.as_ptr());
                        AppendMenuW(menu, flag_for("off"), ID_MODE_OFF, s_off.as_ptr());
                        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                        AppendMenuW(menu, MF_STRING, ID_QUIT, s_quit.as_ptr());
                        let mut pt = Point { x: 0, y: 0 };
                        GetCursorPos(&mut pt);
                        SetForegroundWindow(hwnd);
                        TrackPopupMenu(menu, TPM_RIGHTALIGN | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, std::ptr::null());
                        DestroyMenu(menu);
                    }
                }
                0
            }
            WM_COMMAND => {
                let id = wparam & 0xFFFF;
                match id {
                    ID_OPEN => show_app_window(st.egui_ctx.as_ref(), &st.ctrl),
                    ID_MODE_CURVE | ID_MODE_AUTO | ID_MODE_MAX | ID_MODE_OFF => {
                        let mode = match id {
                            ID_MODE_AUTO => "auto",
                            ID_MODE_MAX => "max",
                            ID_MODE_OFF => "off",
                            _ => "curve",
                        };
                        let tok = read_token();
                        let _ = ipc_call(IpcRequest::SetMode {
                            token: tok,
                            mode: mode.into(),
                            fixed_duty: None,
                            profile: None,
                        });
                        if let Ok(mut pm) = st.ctrl.pending_mode.lock() {
                            *pm = Some(mode.into());
                        }
                        if let Some(ctx) = &st.egui_ctx {
                            ctx.request_repaint();
                        }
                    }
                    ID_QUIT => {
                        st.ctrl.want_quit.store(true, Ordering::SeqCst);
                        let mut nid = NotifyIconDataW::zeroed(hwnd, 1);
                        unsafe { Shell_NotifyIconW(NIM_DELETE, &mut nid) };
                        if let Some(ctx) = &st.egui_ctx {
                            show_app_window(Some(ctx), &st.ctrl);
                            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        }
                        unsafe { PostQuitMessage(0) };
                    }
                    _ => {}
                }
                0
            }
            WM_TIMER => {
                if !st.ctrl.window_visible.load(Ordering::Relaxed) {
                    let tok = read_token();
                    if let Ok(resp) = ipc_call(IpcRequest::Snapshot { token: tok }) {
                        if let Some(snap) = resp.snapshot {
                            let rpm = snap.fans.first().and_then(|f| f.rpm).unwrap_or(0);
                            let duty = snap.applied_duty.map(|d| format!("{d}%")).unwrap_or_else(|| "Auto".into());
                            st.ctrl.set_tooltip(&format!(
                                "Chrultrabook Tools · {:.0}°C · {} RPM ({})",
                                snap.target_temp_c, rpm, duty
                            ));
                        }
                    }
                }
                update_tray_tooltip(hwnd, st);
                0
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                0
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    pub fn spawn_tray_thread(ctrl: TrayController, egui_ctx: Option<egui::Context>) {
        thread::spawn(move || {
            apply_win11_menu_theme(ctrl.theme_pref.load(Ordering::Relaxed));
            let icon = load_embedded_icon(32);
            let _ = TRAY_STATE.set(TrayThreadState { ctrl: ctrl.clone(), egui_ctx, icon });
            let cls = to_w("CrosEcToolsTrayClass");
            let inst = unsafe { GetModuleHandleW(std::ptr::null()) };
            let wc = WndClassW {
                style: 0,
                lpfn_wnd_proc: tray_wnd_proc,
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: inst,
                h_icon: icon,
                h_cursor: std::ptr::null_mut(),
                hbr_background: std::ptr::null_mut(),
                lpsz_menu_name: std::ptr::null(),
                lpsz_class_name: cls.as_ptr(),
            };
            unsafe {
                RegisterClassW(&wc);
                let hwnd = CreateWindowExW(
                    0, cls.as_ptr(), cls.as_ptr(), 0, 0, 0, 0, 0,
                    std::ptr::null_mut(), std::ptr::null_mut(), inst, std::ptr::null_mut(),
                );
                if hwnd.is_null() {
                    return;
                }
                let mut nid = NotifyIconDataW::zeroed(hwnd, 1);
                nid.u_flags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
                nid.u_callback_message = WM_TRAY;
                nid.h_icon = icon;
                fill_tip(&mut nid.sz_tip, "Chrultrabook Tools");
                Shell_NotifyIconW(NIM_ADD, &mut nid);
                SetTimer(hwnd, 1, 5000, std::ptr::null());

                let mut msg = Msg {
                    hwnd: std::ptr::null_mut(),
                    message: 0,
                    wparam: 0,
                    lparam: 0,
                    time: 0,
                    pt: Point { x: 0, y: 0 },
                };
                while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
                Shell_NotifyIconW(NIM_DELETE, &mut nid);
                DestroyIcon(icon);
            }
        });
    }
}

#[cfg(not(windows))]
pub mod platform {
    use super::TrayController;
    use eframe::egui;
    pub fn query_system_dark_mode() -> bool { true }
    pub fn apply_win11_menu_theme(_pref: u8) {}
    pub fn apply_win11_window_chrome(_is_dark: bool, _set_icons: bool) -> bool { true }
    pub fn show_app_window(_ctx: Option<&egui::Context>, ctrl: &TrayController) {
        ctrl.window_visible.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn hide_app_window(_ctx: Option<&egui::Context>, ctrl: &TrayController) {
        ctrl.window_visible.store(false, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn spawn_tray_thread(_ctrl: TrayController, _ctx: Option<egui::Context>) {}
    pub fn spawn_gui_process() {}
    pub fn spawn_tray_only() {}
    pub fn try_acquire_tray_instance() -> bool { true }
}
