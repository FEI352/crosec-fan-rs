use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

pub const APP_WINDOW_TITLE: &str = "Chrultrabook Tools";

/// Generate a crisp 32x32 RGBA cyan fan badge icon (shared between taskbar window icon & Win32 tray icon).
pub fn generate_fan_icon_rgba() -> Vec<u8> {
    let size = 32usize;
    let mut rgba = vec![0u8; size * size * 4];
    let cx = 15.5f32;
    let cy = 15.5f32;
    for y in 0..size {
        for x in 0..size {
            let dx = x as f32 - cx;
            let dy = y as f32 - cy;
            let r = (dx * dx + dy * dy).sqrt();
            let idx = (y * size + x) * 4;
            if r > 15.2 {
                // Transparent outside circular badge
                rgba[idx..idx + 4].copy_from_slice(&[0, 0, 0, 0]);
            } else if r > 13.6 {
                // Crisp cyan ring border
                rgba[idx..idx + 4].copy_from_slice(&[56, 189, 248, 255]);
            } else {
                // Dark slate interior + 5 curved fan blades + bright hub
                let angle = dy.atan2(dx);
                let blade_wave = (5.0 * angle + r * 0.28).sin();
                let is_hub = r < 3.4;
                let is_blade = r >= 3.4 && r <= 12.2 && blade_wave > 0.25;
                if is_hub {
                    rgba[idx..idx + 4].copy_from_slice(&[224, 242, 254, 255]);
                } else if is_blade {
                    rgba[idx..idx + 4].copy_from_slice(&[56, 189, 248, 255]);
                } else {
                    rgba[idx..idx + 4].copy_from_slice(&[18, 24, 38, 255]);
                }
            }
        }
    }
    rgba
}

#[derive(Clone)]
pub struct TrayController {
    pub want_quit: Arc<AtomicBool>,
    pub window_visible: Arc<AtomicBool>,
    pub tooltip: Arc<Mutex<String>>,
    pub pending_mode: Arc<Mutex<Option<String>>>,
}

impl TrayController {
    pub fn new(start_visible: bool) -> Self {
        Self {
            want_quit: Arc::new(AtomicBool::new(false)),
            window_visible: Arc::new(AtomicBool::new(start_visible)),
            tooltip: Arc::new(Mutex::new("Chrultrabook Tools (Rust)".into())),
            pending_mode: Arc::new(Mutex::new(None)),
        }
    }

    pub fn set_tooltip(&self, text: &str) {
        if let Ok(mut g) = self.tooltip.lock() {
            *g = text.to_string();
        }
    }
}

#[cfg(windows)]
pub mod platform {
    use super::{generate_fan_icon_rgba, TrayController, APP_WINDOW_TITLE};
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
    const WM_TIMER: u32 = 0x0113;
    const WM_COMMAND: u32 = 0x0111;
    const WM_DESTROY: u32 = 0x0002;
    const WM_LBUTTONUP: u32 = 0x0202;
    const WM_LBUTTONDBLCLK: u32 = 0x0203;
    const WM_RBUTTONUP: u32 = 0x0205;

    const NIM_ADD: u32 = 0x0000_0000;
    const NIM_MODIFY: u32 = 0x0000_0001;
    const NIM_DELETE: u32 = 0x0000_0002;
    const NIF_MESSAGE: u32 = 0x0000_0001;
    const NIF_ICON: u32 = 0x0000_0002;
    const NIF_TIP: u32 = 0x0000_0004;

    const MF_STRING: u32 = 0x0000_0000;
    const MF_SEPARATOR: u32 = 0x0000_0800;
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
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassW(wc: *const WndClassW) -> u16;
        fn CreateWindowExW(
            ex_style: u32, class_name: *const u16, window_name: *const u16, style: u32,
            x: i32, y: i32, w: i32, h: i32, parent: HWnd, menu: HMenu, inst: HInstance, param: *mut c_void,
        ) -> HWnd;
        fn DefWindowProcW(hwnd: HWnd, msg: u32, wparam: usize, lparam: isize) -> isize;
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
        fn CreateIcon(inst: HInstance, w: i32, h: i32, planes: u8, bpp: u8, and_bits: *const u8, xor_bits: *const u8) -> HIcon;
        fn DestroyIcon(icon: HIcon) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(name: *const u16) -> HInstance;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn Shell_NotifyIconW(dw_message: u32, lp_data: *mut NotifyIconDataW) -> i32;
    }

    fn to_w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn create_win32_tray_icon() -> HIcon {
        let rgba = generate_fan_icon_rgba();
        let mut xor_bgra = vec![0u8; 32 * 32 * 4];
        let mut and_mask = vec![0u8; 32 * 4]; // 1 bit per pixel, 32 pixels = 4 bytes/row
        for y in 0..32usize {
            for x in 0..32usize {
                let s = (y * 32 + x) * 4;
                // Win32 CreateIcon XOR mask is top-down BGRA
                xor_bgra[s] = rgba[s + 2];
                xor_bgra[s + 1] = rgba[s + 1];
                xor_bgra[s + 2] = rgba[s];
                xor_bgra[s + 3] = rgba[s + 3];
                if rgba[s + 3] < 128 {
                    and_mask[y * 4 + (x / 8)] |= 0x80 >> (x % 8);
                }
            }
        }
        unsafe {
            CreateIcon(
                GetModuleHandleW(std::ptr::null()),
                32,
                32,
                1,
                32,
                and_mask.as_ptr(),
                xor_bgra.as_ptr(),
            )
        }
    }

    pub fn show_app_window(egui_ctx: &egui::Context, ctrl: &TrayController) {
        let title_w = to_w(APP_WINDOW_TITLE);
        unsafe {
            let hwnd = FindWindowW(std::ptr::null(), title_w.as_ptr());
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_SHOW);
                ShowWindow(hwnd, SW_RESTORE);
                SetForegroundWindow(hwnd);
            }
        }
        ctrl.window_visible.store(true, Ordering::SeqCst);
        egui_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        egui_ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        egui_ctx.request_repaint();
    }

    pub fn hide_app_window(egui_ctx: &egui::Context, ctrl: &TrayController) {
        ctrl.window_visible.store(false, Ordering::SeqCst);
        let title_w = to_w(APP_WINDOW_TITLE);
        unsafe {
            let hwnd = FindWindowW(std::ptr::null(), title_w.as_ptr());
            if !hwnd.is_null() {
                ShowWindow(hwnd, SW_HIDE);
            }
        }
        egui_ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
    }

    struct TrayThreadState {
        ctrl: TrayController,
        egui_ctx: egui::Context,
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
        let mut nid = NotifyIconDataW {
            cb_size: size_of::<NotifyIconDataW>() as u32,
            hwnd,
            u_id: 1,
            u_flags: NIF_TIP,
            u_callback_message: WM_TRAY,
            h_icon: st.icon,
            sz_tip: [0u16; 128],
        };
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
                        hide_app_window(&st.egui_ctx, &st.ctrl);
                    } else {
                        show_app_window(&st.egui_ctx, &st.ctrl);
                    }
                } else if ev == WM_RBUTTONUP {
                    unsafe {
                        let menu = CreatePopupMenu();
                        let s_open = to_w("打开 Chrultrabook Tools");
                        let s_curve = to_w("风扇模式：自定义曲线 (Curve)");
                        let s_auto = to_w("风扇模式：EC 自动 (Auto)");
                        let s_max = to_w("风扇模式：100% 满速 (Max)");
                        let s_off = to_w("风扇模式：停转 (Off)");
                        let s_quit = to_w("退出界面（后台服务继续运行）");
                        AppendMenuW(menu, MF_STRING, ID_OPEN, s_open.as_ptr());
                        AppendMenuW(menu, MF_SEPARATOR, 0, std::ptr::null());
                        AppendMenuW(menu, MF_STRING, ID_MODE_CURVE, s_curve.as_ptr());
                        AppendMenuW(menu, MF_STRING, ID_MODE_AUTO, s_auto.as_ptr());
                        AppendMenuW(menu, MF_STRING, ID_MODE_MAX, s_max.as_ptr());
                        AppendMenuW(menu, MF_STRING, ID_MODE_OFF, s_off.as_ptr());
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
                    ID_OPEN => show_app_window(&st.egui_ctx, &st.ctrl),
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
                        st.egui_ctx.request_repaint();
                    }
                    ID_QUIT => {
                        st.ctrl.want_quit.store(true, Ordering::SeqCst);
                        let mut nid = NotifyIconDataW {
                            cb_size: size_of::<NotifyIconDataW>() as u32,
                            hwnd,
                            u_id: 1,
                            u_flags: 0,
                            u_callback_message: 0,
                            h_icon: std::ptr::null_mut(),
                            sz_tip: [0u16; 128],
                        };
                        unsafe { Shell_NotifyIconW(NIM_DELETE, &mut nid) };
                        show_app_window(&st.egui_ctx, &st.ctrl);
                        st.egui_ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                        unsafe { PostQuitMessage(0) };
                    }
                    _ => {}
                }
                0
            }
            WM_TIMER => {
                // While window is hidden in tray, refresh tooltip lazily every 5s via zero-subprocess IPC
                if !st.ctrl.window_visible.load(Ordering::Relaxed) {
                    let tok = read_token();
                    if let Ok(resp) = ipc_call(IpcRequest::Snapshot { token: tok }) {
                        if let Some(snap) = resp.snapshot {
                            let rpm = snap.fans.first().and_then(|f| f.rpm).unwrap_or(0);
                            let duty = snap.applied_duty.map(|d| format!("{d}%")).unwrap_or_else(|| "Auto".into());
                            st.ctrl.set_tooltip(&format!(
                                "Chrultrabook Tools · {:.0}°C · {} RPM ({} {})",
                                snap.target_temp_c, rpm, snap.mode, duty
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

    pub fn spawn_tray_thread(ctrl: TrayController, egui_ctx: egui::Context) {
        thread::spawn(move || {
            let icon = create_win32_tray_icon();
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
                let mut nid = NotifyIconDataW {
                    cb_size: size_of::<NotifyIconDataW>() as u32,
                    hwnd,
                    u_id: 1,
                    u_flags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
                    u_callback_message: WM_TRAY,
                    h_icon: icon,
                    sz_tip: [0u16; 128],
                };
                fill_tip(&mut nid.sz_tip, "Chrultrabook Tools (Rust)");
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
    pub fn show_app_window(_ctx: &egui::Context, ctrl: &TrayController) {
        ctrl.window_visible.store(true, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn hide_app_window(_ctx: &egui::Context, ctrl: &TrayController) {
        ctrl.window_visible.store(false, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn spawn_tray_thread(_ctrl: TrayController, _ctx: egui::Context) {}
}
