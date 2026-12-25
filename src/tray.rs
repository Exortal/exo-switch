//! Native System Tray (Windows Win32 Notification Area + Linux StatusNotifierItem/D-Bus).
//!
//! Keeps `exo-switch` in the system tray when its UI window is closed, keeps the
//! local proxy running in the background, and lets the user reopen the UI,
//! pause/resume the proxy, or quit cleanly from the tray menu.

use std::sync::Arc;
use tokio::sync::Notify;

use crate::proxy::AppState;

#[cfg(windows)]
pub fn spawn_tray(state: Arc<AppState>, shutdown_notify: Arc<Notify>) {
    std::thread::Builder::new()
        .name("exo-tray".into())
        .spawn(move || {
            win_tray::run_tray_loop(state, shutdown_notify);
        })
        .ok();
}

#[cfg(target_os = "linux")]
pub fn spawn_tray(state: Arc<AppState>, shutdown_notify: Arc<Notify>) {
    linux_tray::spawn(state, shutdown_notify);
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn spawn_tray(_state: Arc<AppState>, _shutdown_notify: Arc<Notify>) {}

/// Shows a desktop notification from the tray/session.
#[cfg(windows)]
pub fn notify(title: &str, body: &str) {
    win_tray::notify(title, body);
}

#[cfg(target_os = "linux")]
pub fn notify(title: &str, body: &str) {
    linux_tray::notify(title, body);
}

#[cfg(not(any(windows, target_os = "linux")))]
pub fn notify(_title: &str, _body: &str) {}

/// Removes the native tray icon cleanly before exiting (prevents ghost icons on update/restart).
#[cfg(windows)]
pub fn shutdown_tray() {
    win_tray::remove_icon();
}

#[cfg(not(windows))]
pub fn shutdown_tray() {}

#[cfg(windows)]
mod win_tray {
    use std::ffi::c_void;
    use std::ptr;
    use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, OnceLock};
    use std::time::{SystemTime, UNIX_EPOCH};
    use tokio::sync::Notify;

    use crate::proxy::AppState;

    type HINSTANCE = *mut c_void;
    type HWND = *mut c_void;
    type HICON = *mut c_void;
    type HMENU = *mut c_void;
    type HBRUSH = *mut c_void;
    type HCURSOR = *mut c_void;
    type HANDLE = *mut c_void;
    type WPARAM = usize;
    type LPARAM = isize;
    type LRESULT = isize;
    type BOOL = i32;
    type UINT = u32;
    type DWORD = u32;
    type ATOM = u16;
    type WNDPROC = Option<unsafe extern "system" fn(HWND, UINT, WPARAM, LPARAM) -> LRESULT>;

    const WM_NULL: UINT = 0x0000;
    const WM_DESTROY: UINT = 0x0002;
    const WM_CONTEXTMENU: UINT = 0x007B;
    const WM_LBUTTONUP: UINT = 0x0202;
    const WM_LBUTTONDBLCLK: UINT = 0x0203;
    const WM_RBUTTONUP: UINT = 0x0205;
    const WM_APP: UINT = 0x8000;
    const WM_TRAYICON: UINT = WM_APP + 1;

    const NIM_ADD: DWORD = 0x00000000;
    const NIM_MODIFY: DWORD = 0x00000001;
    const NIM_DELETE: DWORD = 0x00000002;

    const NIF_MESSAGE: UINT = 0x00000001;
    const NIF_ICON: UINT = 0x00000002;
    const NIF_TIP: UINT = 0x00000004;
    const NIF_INFO: UINT = 0x00000010;
    const NIN_BALLOONUSERCLICK: UINT = 0x0405;
    const NIIF_INFO: DWORD = 0x00000001;

    const IMAGE_ICON: UINT = 1;
    const LR_LOADFROMFILE: UINT = 0x0010;
    const LR_DEFAULTSIZE: UINT = 0x0040;
    const IDI_APPLICATION: *const u16 = 32512 as *const u16;

    const MF_STRING: UINT = 0x00000000;
    const MF_SEPARATOR: UINT = 0x00000800;

    const TPM_LEFTALIGN: UINT = 0x0000;
    const TPM_BOTTOMALIGN: UINT = 0x0020;
    const TPM_NONOTIFY: UINT = 0x0080;
    const TPM_RETURNCMD: UINT = 0x0100;

    const TRAY_ICON_ID: UINT = 1;
    const CMD_OPEN: usize = 1001;
    const CMD_TOGGLE: usize = 1002;
    const CMD_QUIT: usize = 1003;

    #[repr(C)]
    struct POINT {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct MSG {
        hwnd: HWND,
        message: UINT,
        w_param: WPARAM,
        l_param: LPARAM,
        time: DWORD,
        pt: POINT,
    }

    #[repr(C)]
    struct WNDCLASSW {
        style: UINT,
        lpfn_wnd_proc: WNDPROC,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: HINSTANCE,
        h_icon: HICON,
        h_cursor: HCURSOR,
        hbr_background: HBRUSH,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
    }

    #[repr(C)]
    struct GUID {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C)]
    struct NOTIFYICONDATAW {
        cb_size: DWORD,
        h_wnd: HWND,
        u_id: UINT,
        u_flags: UINT,
        u_callback_message: UINT,
        h_icon: HICON,
        sz_tip: [u16; 128],
        dw_state: DWORD,
        dw_state_mask: DWORD,
        sz_info: [u16; 256],
        u_timeout_or_version: UINT,
        sz_info_title: [u16; 64],
        dw_info_flags: DWORD,
        guid_item: GUID,
        h_balloon_icon: HICON,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> HINSTANCE;
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassW(lp_wnd_class: *const WNDCLASSW) -> ATOM;
        fn CreateWindowExW(
            dw_ex_style: DWORD,
            lp_class_name: *const u16,
            lp_window_name: *const u16,
            dw_style: DWORD,
            x: i32,
            y: i32,
            n_width: i32,
            n_height: i32,
            h_wnd_parent: HWND,
            h_menu: HMENU,
            h_instance: HINSTANCE,
            lp_param: *mut c_void,
        ) -> HWND;
        fn DefWindowProcW(h_wnd: HWND, msg: UINT, w_param: WPARAM, l_param: LPARAM) -> LRESULT;
        fn GetMessageW(
            lp_msg: *mut MSG,
            h_wnd: HWND,
            w_msg_filter_min: UINT,
            w_msg_filter_max: UINT,
        ) -> BOOL;
        fn TranslateMessage(lp_msg: *const MSG) -> BOOL;
        fn DispatchMessageW(lp_msg: *const MSG) -> LRESULT;
        fn PostQuitMessage(n_exit_code: i32);
        fn PostMessageW(h_wnd: HWND, msg: UINT, w_param: WPARAM, l_param: LPARAM) -> BOOL;
        fn DestroyWindow(h_wnd: HWND) -> BOOL;
        fn LoadImageW(
            h_inst: HINSTANCE,
            name: *const u16,
            r#type: UINT,
            cx: i32,
            cy: i32,
            fu_load: UINT,
        ) -> HANDLE;
        fn LoadIconW(h_instance: HINSTANCE, lp_icon_name: *const u16) -> HICON;
        fn DestroyIcon(h_icon: HICON) -> BOOL;
        fn CreatePopupMenu() -> HMENU;
        fn AppendMenuW(
            h_menu: HMENU,
            u_flags: UINT,
            u_id_new_item: usize,
            lp_new_item: *const u16,
        ) -> BOOL;
        fn SetMenuDefaultItem(h_menu: HMENU, u_item: UINT, f_by_pos: UINT) -> BOOL;
        fn TrackPopupMenu(
            h_menu: HMENU,
            u_flags: UINT,
            x: i32,
            y: i32,
            n_reserved: i32,
            h_wnd: HWND,
            prc_rect: *const c_void,
        ) -> BOOL;
        fn DestroyMenu(h_menu: HMENU) -> BOOL;
        fn SetForegroundWindow(h_wnd: HWND) -> BOOL;
        fn GetCursorPos(lp_point: *mut POINT) -> BOOL;
        fn RegisterWindowMessageW(lp_string: *const u16) -> UINT;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn Shell_NotifyIconW(dw_message: DWORD, lp_data: *const NOTIFYICONDATAW) -> BOOL;
    }

    struct TrayContext {
        state: Arc<AppState>,
        shutdown_notify: Arc<Notify>,
        icon_ptr: usize,
    }

    static TRAY_CTX: OnceLock<TrayContext> = OnceLock::new();
    static WM_TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
    static TRAY_HWND: AtomicUsize = AtomicUsize::new(0);
    static LAST_OPEN_MS: AtomicU64 = AtomicU64::new(0);

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    /// Fills a fixed text field, always leaving the closing zero.
    fn write_tip(buf: &mut [u16], text: &str) {
        buf.fill(0);
        let room = buf.len() - 1;
        for (i, ch) in text.encode_utf16().take(room).enumerate() {
            buf[i] = ch;
        }
    }

    fn make_nid(hwnd: HWND, hicon: HICON, tip: &str) -> NOTIFYICONDATAW {
        let mut nid = NOTIFYICONDATAW {
            cb_size: std::mem::size_of::<NOTIFYICONDATAW>() as DWORD,
            h_wnd: hwnd,
            u_id: TRAY_ICON_ID,
            u_flags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            u_callback_message: WM_TRAYICON,
            h_icon: hicon,
            sz_tip: [0u16; 128],
            dw_state: 0,
            dw_state_mask: 0,
            sz_info: [0u16; 256],
            u_timeout_or_version: 0,
            sz_info_title: [0u16; 64],
            dw_info_flags: 0,
            guid_item: GUID {
                data1: 0,
                data2: 0,
                data3: 0,
                data4: [0u8; 8],
            },
            h_balloon_icon: ptr::null_mut(),
        };
        write_tip(&mut nid.sz_tip, tip);
        nid
    }

    pub fn remove_icon() {
        let hwnd = TRAY_HWND.swap(0, Ordering::SeqCst);
        if hwnd != 0 {
            let nid = make_nid(hwnd as HWND, ptr::null_mut(), "");
            unsafe {
                Shell_NotifyIconW(NIM_DELETE, &nid);
                PostMessageW(hwnd as HWND, WM_DESTROY, 0, 0);
            }
        }
    }

    pub fn notify(title: &str, body: &str) {
        let hwnd = TRAY_HWND.load(Ordering::Relaxed);
        let Some(ctx) = TRAY_CTX.get().filter(|_| hwnd != 0) else {
            return;
        };
        let mut nid = make_nid(
            hwnd as HWND,
            ctx.icon_ptr as HICON,
            &current_tip(&ctx.state),
        );
        nid.u_flags |= NIF_INFO;
        nid.dw_info_flags = NIIF_INFO;
        write_tip(&mut nid.sz_info_title, title);
        write_tip(&mut nid.sz_info, body);
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    fn current_tip(state: &AppState) -> String {
        let status = if state.enabled.load(Ordering::Relaxed) {
            "Running"
        } else {
            "Paused"
        };
        format!(
            "Exo Switch — Proxy {status} ({})",
            crate::config::base_local_url()
        )
    }

    fn load_embedded_tray_icon() -> HICON {
        let ico_path = crate::config::data_dir().join("exo-switch.ico");
        let _ = std::fs::create_dir_all(crate::config::data_dir());
        let needs_write = std::fs::metadata(&ico_path)
            .map(|m| m.len() != crate::FAVICON_ICO.len() as u64)
            .unwrap_or(true);
        if needs_write {
            let _ = std::fs::write(&ico_path, crate::FAVICON_ICO);
        }
        let wide_path = to_wide(&ico_path.to_string_lossy());
        let handle = unsafe {
            LoadImageW(
                ptr::null_mut(),
                wide_path.as_ptr(),
                IMAGE_ICON,
                0,
                0,
                LR_LOADFROMFILE | LR_DEFAULTSIZE,
            )
        };
        if !handle.is_null() {
            handle as HICON
        } else {
            unsafe { LoadIconW(ptr::null_mut(), IDI_APPLICATION) }
        }
    }

    fn open_window_debounced() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let prev = LAST_OPEN_MS.load(Ordering::Relaxed);
        if now.saturating_sub(prev) < 750 {
            return;
        }
        LAST_OPEN_MS.store(now, Ordering::Relaxed);
        crate::launch_app_window();
    }

    unsafe fn show_context_menu(hwnd: HWND) {
        let Some(ctx) = TRAY_CTX.get() else {
            return;
        };
        let hmenu = CreatePopupMenu();
        if hmenu.is_null() {
            return;
        }

        let is_enabled = ctx.state.enabled.load(Ordering::Relaxed);
        let lbl_open = to_wide("Open Exo Switch");
        let lbl_toggle = to_wide(if is_enabled {
            "Pause Proxy"
        } else {
            "Resume Proxy"
        });
        let lbl_quit = to_wide("Quit Exo Switch");

        AppendMenuW(hmenu, MF_STRING, CMD_OPEN, lbl_open.as_ptr());
        SetMenuDefaultItem(hmenu, CMD_OPEN as UINT, 0);
        AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null());
        AppendMenuW(hmenu, MF_STRING, CMD_TOGGLE, lbl_toggle.as_ptr());
        AppendMenuW(hmenu, MF_SEPARATOR, 0, ptr::null());
        AppendMenuW(hmenu, MF_STRING, CMD_QUIT, lbl_quit.as_ptr());

        SetForegroundWindow(hwnd);
        let mut pt = POINT { x: 0, y: 0 };
        GetCursorPos(&mut pt);
        let cmd = TrackPopupMenu(
            hmenu,
            TPM_LEFTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD | TPM_NONOTIFY,
            pt.x,
            pt.y,
            0,
            hwnd,
            ptr::null(),
        ) as usize;
        PostMessageW(hwnd, WM_NULL, 0, 0);
        DestroyMenu(hmenu);

        match cmd {
            CMD_OPEN => open_window_debounced(),
            CMD_TOGGLE => {
                let prev = ctx.state.enabled.load(Ordering::Relaxed);
                ctx.state.enabled.store(!prev, Ordering::Relaxed);
                ctx.state
                    .emit_event("proxy_toggle", serde_json::json!({ "enabled": !prev }));
                let nid = make_nid(hwnd, ctx.icon_ptr as HICON, &current_tip(&ctx.state));
                Shell_NotifyIconW(NIM_MODIFY, &nid);
            }
            CMD_QUIT => {
                let nid = make_nid(hwnd, ptr::null_mut(), "");
                Shell_NotifyIconW(NIM_DELETE, &nid);
                ctx.shutdown_notify.notify_waiters();
                DestroyWindow(hwnd);
            }
            _ => {}
        }
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: UINT,
        w_param: WPARAM,
        l_param: LPARAM,
    ) -> LRESULT {
        let taskbar_msg = WM_TASKBAR_CREATED.load(Ordering::Relaxed);
        if taskbar_msg != 0 && msg == taskbar_msg {
            if let Some(ctx) = TRAY_CTX.get() {
                let nid = make_nid(hwnd, ctx.icon_ptr as HICON, &current_tip(&ctx.state));
                Shell_NotifyIconW(NIM_ADD, &nid);
            }
            return 0;
        }

        match msg {
            WM_TRAYICON => {
                let event = (l_param as u32) & 0xFFFF;
                match event {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK | NIN_BALLOONUSERCLICK => {
                        open_window_debounced()
                    }
                    WM_RBUTTONUP | WM_CONTEXTMENU => show_context_menu(hwnd),
                    _ => {}
                }
                0
            }
            WM_DESTROY => {
                let nid = make_nid(hwnd, ptr::null_mut(), "");
                Shell_NotifyIconW(NIM_DELETE, &nid);
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, w_param, l_param),
        }
    }

    pub fn run_tray_loop(state: Arc<AppState>, shutdown_notify: Arc<Notify>) {
        unsafe {
            let hinstance = GetModuleHandleW(ptr::null());
            let class_name = to_wide("ExoSwitchTrayWindowClass");
            let window_title = to_wide("Exo Switch Tray");

            let wc = WNDCLASSW {
                style: 0,
                lpfn_wnd_proc: Some(tray_wnd_proc),
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance: hinstance,
                h_icon: ptr::null_mut(),
                h_cursor: ptr::null_mut(),
                hbr_background: ptr::null_mut(),
                lpsz_menu_name: ptr::null(),
                lpsz_class_name: class_name.as_ptr(),
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                window_title.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                ptr::null_mut(),
                ptr::null_mut(),
                hinstance,
                ptr::null_mut(),
            );
            if hwnd.is_null() {
                return;
            }

            let tb_msg_name = to_wide("TaskbarCreated");
            WM_TASKBAR_CREATED.store(
                RegisterWindowMessageW(tb_msg_name.as_ptr()),
                Ordering::Relaxed,
            );

            let hicon = load_embedded_tray_icon();
            let _ = TRAY_CTX.set(TrayContext {
                state: state.clone(),
                shutdown_notify,
                icon_ptr: hicon as usize,
            });

            let nid = make_nid(hwnd, hicon, &current_tip(&state));
            Shell_NotifyIconW(NIM_ADD, &nid);
            TRAY_HWND.store(hwnd as usize, Ordering::Relaxed);

            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, ptr::null_mut(), 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            let del_nid = make_nid(hwnd, ptr::null_mut(), "");
            Shell_NotifyIconW(NIM_DELETE, &del_nid);
            if !hicon.is_null() {
                DestroyIcon(hicon);
            }
        }
    }
}

#[cfg(target_os = "linux")]
mod linux_tray {
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::{SystemTime, UNIX_EPOCH};
    use ksni::menu::StandardItem;
    use ksni::{Icon, MenuItem, ToolTip, Tray, TrayMethods};
    use tokio::sync::Notify;

    use crate::proxy::AppState;

    static LAST_LAUNCH_MS: AtomicU64 = AtomicU64::new(0);

    fn now_ms() -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0)
    }

    fn open_window_debounced() {
        let now = now_ms();
        let prev = LAST_LAUNCH_MS.load(Ordering::Relaxed);
        if now.saturating_sub(prev) < 1200 {
            return;
        }
        LAST_LAUNCH_MS.store(now, Ordering::Relaxed);
        tokio::task::spawn_blocking(crate::launch_app_window);
    }

    fn decode_png_icon(bytes: &[u8]) -> Option<Icon> {
        let mut decoder = png::Decoder::new(bytes);
        decoder.set_transformations(
            png::Transformations::EXPAND
                | png::Transformations::STRIP_16
                | png::Transformations::ALPHA,
        );
        let mut reader = decoder.read_info().ok()?;
        let mut buf = vec![0u8; reader.output_buffer_size()];
        let info = reader.next_frame(&mut buf).ok()?;
        let raw = &buf[..info.buffer_size()];
        let pixel_count = (info.width as usize).checked_mul(info.height as usize)?;
        let mut argb = Vec::with_capacity(pixel_count * 4);
        match info.color_type {
            png::ColorType::Rgba => {
                for px in raw.chunks_exact(4) {
                    argb.extend_from_slice(&[px[3], px[0], px[1], px[2]]);
                }
            }
            png::ColorType::Rgb => {
                for px in raw.chunks_exact(3) {
                    argb.extend_from_slice(&[255, px[0], px[1], px[2]]);
                }
            }
            png::ColorType::GrayscaleAlpha => {
                for px in raw.chunks_exact(2) {
                    argb.extend_from_slice(&[px[1], px[0], px[0], px[0]]);
                }
            }
            png::ColorType::Grayscale => {
                for &g in raw {
                    argb.extend_from_slice(&[255, g, g, g]);
                }
            }
            _ => return None,
        }
        Some(Icon {
            width: info.width as i32,
            height: info.height as i32,
            data: argb,
        })
    }

    fn embedded_icons() -> Vec<Icon> {
        const ICON_32: &[u8] = include_bytes!("../src-tauri/icons/32x32.png");
        const ICON_128: &[u8] = include_bytes!("../src-tauri/icons/128x128.png");
        [ICON_32, ICON_128]
            .into_iter()
            .filter_map(decode_png_icon)
            .collect()
    }

    struct ExoLinuxTray {
        state: Arc<AppState>,
        shutdown_notify: Arc<Notify>,
        icons: Vec<Icon>,
    }

    impl ExoLinuxTray {
        fn status_text(&self) -> String {
            let status = if self.state.enabled.load(Ordering::Relaxed) {
                "Running"
            } else {
                "Paused"
            };
            format!(
                "Proxy {status} ({})",
                crate::config::base_local_url()
            )
        }
    }

    impl Tray for ExoLinuxTray {
        fn id(&self) -> String {
            "exo-switch".into()
        }

        fn title(&self) -> String {
            "Exo Switch".into()
        }

        fn icon_name(&self) -> String {
            "exo-switch".into()
        }

        fn icon_pixmap(&self) -> Vec<Icon> {
            self.icons.clone()
        }

        fn tool_tip(&self) -> ToolTip {
            ToolTip {
                icon_name: "exo-switch".into(),
                icon_pixmap: Vec::new(),
                title: "Exo Switch".into(),
                description: self.status_text(),
            }
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            open_window_debounced();
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            let enabled = self.state.enabled.load(Ordering::Relaxed);
            vec![
                MenuItem::Standard(StandardItem {
                    label: "Open Exo Switch".into(),
                    activate: Box::new(|_| open_window_debounced()),
                    ..Default::default()
                }),
                MenuItem::Standard(StandardItem {
                    label: if enabled {
                        "Pause Proxy".into()
                    } else {
                        "Resume Proxy".into()
                    },
                    activate: Box::new(|this: &mut Self| {
                        let prev = this.state.enabled.load(Ordering::Relaxed);
                        this.state.enabled.store(!prev, Ordering::Relaxed);
                        this.state.emit_event(
                            "proxy_toggle",
                            serde_json::json!({ "enabled": !prev }),
                        );
                    }),
                    ..Default::default()
                }),
                MenuItem::Separator,
                MenuItem::Standard(StandardItem {
                    label: "Quit Exo Switch".into(),
                    activate: Box::new(|this: &mut Self| {
                        this.shutdown_notify.notify_waiters();
                    }),
                    ..Default::default()
                }),
            ]
        }
    }

    fn has_nonempty_env(name: &str) -> bool {
        std::env::var_os(name).is_some_and(|v| !v.is_empty())
    }

    fn spawn_and_reap(mut cmd: Command) -> bool {
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match cmd.spawn() {
            Ok(mut child) => {
                std::thread::spawn(move || {
                    let _ = child.wait();
                });
                true
            }
            Err(_) => false,
        }
    }

    pub fn spawn(state: Arc<AppState>, shutdown_notify: Arc<Notify>) {
        // Skip spawning D-Bus tray when there is no graphical/D-Bus session.
        if !has_nonempty_env("DBUS_SESSION_BUS_ADDRESS")
            && !has_nonempty_env("DISPLAY")
            && !has_nonempty_env("WAYLAND_DISPLAY")
        {
            return;
        }
        tokio::spawn(async move {
            let tray = ExoLinuxTray {
                state: state.clone(),
                shutdown_notify: shutdown_notify.clone(),
                icons: embedded_icons(),
            };
            let handle = match tray.assume_sni_available(true).spawn().await {
                Ok(h) => h,
                Err(e) => {
                    crate::config::trace_line(&format!("TRAY_LINUX      | unavailable: {e}"));
                    return;
                }
            };
            // Watch proxy enabled state without subscribing to `events_tx` (so
            // `events_tx.receiver_count() == 0` stays accurate for desktop notices).
            let mut last_enabled = state.enabled.load(Ordering::Relaxed);
            let mut ticker = tokio::time::interval(std::time::Duration::from_secs(1));
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                tokio::select! {
                    _ = shutdown_notify.notified() => {
                        handle.shutdown().await;
                        break;
                    }
                    _ = ticker.tick() => {
                        let cur = state.enabled.load(Ordering::Relaxed);
                        if cur != last_enabled {
                            last_enabled = cur;
                            handle.update(|_| {}).await;
                        }
                    }
                }
            }
        });
    }

    fn installed_icon_arg() -> String {
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                for rel in ["assets/icon.png", "icon.png"] {
                    let p = dir.join(rel);
                    if p.exists() {
                        return p.to_string_lossy().into_owned();
                    }
                }
            }
        }
        "exo-switch".into()
    }

    pub fn remove_icon() {
        let hwnd = TRAY_HWND.swap(0, Ordering::SeqCst);
        if hwnd != 0 {
            let nid = make_nid(hwnd as HWND, ptr::null_mut(), "");
            unsafe {
                Shell_NotifyIconW(NIM_DELETE, &nid);
                PostMessageW(hwnd as HWND, WM_DESTROY, 0, 0);
            }
        }
    }

    pub fn notify(title: &str, body: &str) {
        if !has_nonempty_env("DBUS_SESSION_BUS_ADDRESS")
            && !has_nonempty_env("DISPLAY")
            && !has_nonempty_env("WAYLAND_DISPLAY")
        {
            return;
        }
        let icon = installed_icon_arg();
        let mut ns = Command::new("notify-send");
        ns.args(["--app-name=Exo Switch", "--icon", &icon, "--", title, body]);
        let sent = spawn_and_reap(ns);
        if !sent {
            let gvariant_str = |s: &str| {
                format!(
                    "'{}'",
                    s.replace('\\', "\\\\")
                        .replace('\'', "\\'")
                        .replace('\n', "\\n")
                        .replace('\r', "")
                )
            };
            let mut gb = Command::new("gdbus");
            gb.args([
                "call",
                "--session",
                "--dest",
                "org.freedesktop.Notifications",
                "--object-path",
                "/org/freedesktop/Notifications",
                "--method",
                "org.freedesktop.Notifications.Notify",
                "'Exo Switch'",
                "0",
                &gvariant_str(&icon),
                &gvariant_str(title),
                &gvariant_str(body),
                "[]",
                "{}",
                "5000",
            ]);
            let _ = spawn_and_reap(gb);
        }
    }
}
