use std::sync::mpsc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    Toggle,
    Quit,
}

pub struct TrayHandle {
    rx: mpsc::Receiver<TrayCommand>,
    #[cfg(target_os = "windows")]
    hwnd: isize,
}

impl TrayHandle {
    pub fn start() -> Self {
        let (tx, rx) = mpsc::channel();
        #[cfg(target_os = "windows")]
        {
            let hwnd = win32::spawn(tx);
            Self { rx, hwnd }
        }
        #[cfg(not(target_os = "windows"))]
        {
            let _ = tx;
            Self { rx }
        }
    }

    pub fn try_recv(&self) -> Option<TrayCommand> {
        self.rx.try_recv().ok()
    }

    pub fn notify(&self, title: &str, body: &str) {
        #[cfg(target_os = "windows")]
        if self.hwnd != 0 {
            win32::notify(self.hwnd, title, body);
        }
        #[cfg(not(target_os = "windows"))]
        let _ = (title, body);
    }
}

impl Drop for TrayHandle {
    fn drop(&mut self) {
        #[cfg(target_os = "windows")]
        if self.hwnd != 0 {
            win32::shutdown(self.hwnd);
        }
    }
}

#[cfg(target_os = "windows")]
mod win32 {
    use super::TrayCommand;
    use std::ffi::c_void;
    use std::ptr::null;
    use std::sync::mpsc;

    const WM_APP: u32 = 0x8000;
    const WM_TRAY: u32 = WM_APP + 1;
    const WM_COMMAND: u32 = 0x0111;
    const WM_CLOSE: u32 = 0x0010;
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
    const NIF_INFO: u32 = 0x0000_0010;
    const NIIF_INFO: u32 = 0x0000_0001;

    const MF_STRING: u32 = 0x0000_0000;
    const TPM_RIGHTALIGN: u32 = 0x0008;
    const TPM_BOTTOMALIGN: u32 = 0x0020;
    const TPM_RETURNCMD: u32 = 0x0100;

    const ID_TOGGLE: usize = 1001;
    const ID_QUIT: usize = 1002;
    const HWND_MESSAGE: isize = -3;
    const IDI_APPLICATION: *const u16 = 32512 as *const u16;

    #[repr(C)]
    struct Point {
        x: i32,
        y: i32,
    }

    #[repr(C)]
    struct Msg {
        hwnd: isize,
        message: u32,
        wparam: usize,
        lparam: isize,
        time: u32,
        pt: Point,
    }

    #[repr(C)]
    struct WndClassExW {
        cb_size: u32,
        style: u32,
        lpfn_wnd_proc: unsafe extern "system" fn(isize, u32, usize, isize) -> isize,
        cb_cls_extra: i32,
        cb_wnd_extra: i32,
        h_instance: isize,
        h_icon: isize,
        h_cursor: isize,
        hbr_background: isize,
        lpsz_menu_name: *const u16,
        lpsz_class_name: *const u16,
        h_icon_sm: isize,
    }

    #[repr(C)]
    struct NotifyIconDataW {
        cb_size: u32,
        hwnd: isize,
        u_id: u32,
        u_flags: u32,
        u_callback_message: u32,
        h_icon: isize,
        sz_tip: [u16; 128],
        dw_state: u32,
        dw_state_mask: u32,
        sz_info: [u16; 256],
        u_version: u32,
        sz_info_title: [u16; 64],
        dw_info_flags: u32,
        guid_item: [u8; 16],
        h_balloon_icon: isize,
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(lp_module_name: *const u16) -> isize;
    }

    #[link(name = "user32")]
    extern "system" {
        fn RegisterClassExW(lpwcx: *const WndClassExW) -> u16;
        fn CreateWindowExW(
            dw_ex_style: u32,
            lp_class_name: *const u16,
            lp_window_name: *const u16,
            dw_style: u32,
            x: i32,
            y: i32,
            n_width: i32,
            n_height: i32,
            h_wnd_parent: isize,
            h_menu: isize,
            h_instance: isize,
            lp_param: *const c_void,
        ) -> isize;
        fn DefWindowProcW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> isize;
        fn GetMessageW(lp_msg: *mut Msg, hwnd: isize, min: u32, max: u32) -> i32;
        fn TranslateMessage(lp_msg: *const Msg) -> i32;
        fn DispatchMessageW(lp_msg: *const Msg) -> isize;
        fn PostMessageW(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> i32;
        fn PostQuitMessage(n_exit_code: i32);
        fn DestroyWindow(hwnd: isize) -> i32;
        fn SetWindowLongPtrW(hwnd: isize, n_index: i32, dw_new_long: isize) -> isize;
        fn GetWindowLongPtrW(hwnd: isize, n_index: i32) -> isize;
        fn LoadIconW(h_instance: isize, lp_icon_name: *const u16) -> isize;
        fn CreatePopupMenu() -> isize;
        fn AppendMenuW(
            h_menu: isize,
            u_flags: u32,
            u_id_new_item: usize,
            lp_new_item: *const u16,
        ) -> i32;
        fn TrackPopupMenu(
            h_menu: isize,
            u_flags: u32,
            x: i32,
            y: i32,
            n_reserved: i32,
            hwnd: isize,
            prc_rect: *const c_void,
        ) -> i32;
        fn DestroyMenu(h_menu: isize) -> i32;
        fn GetCursorPos(lp_point: *mut Point) -> i32;
        fn SetForegroundWindow(hwnd: isize) -> i32;
    }

    #[link(name = "shell32")]
    extern "system" {
        fn Shell_NotifyIconW(dw_message: u32, lp_data: *const NotifyIconDataW) -> i32;
    }

    const GWLP_USERDATA: i32 = -21;

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn icon_data(hwnd: isize, h_icon: isize) -> NotifyIconDataW {
        let mut tip = [0u16; 128];
        for (i, ch) in "FrostDC".encode_utf16().enumerate().take(127) {
            tip[i] = ch;
        }
        NotifyIconDataW {
            cb_size: std::mem::size_of::<NotifyIconDataW>() as u32,
            hwnd,
            u_id: 1,
            u_flags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            u_callback_message: WM_TRAY,
            h_icon,
            sz_tip: tip,
            dw_state: 0,
            dw_state_mask: 0,
            sz_info: [0; 256],
            u_version: 0,
            sz_info_title: [0; 64],
            dw_info_flags: 0,
            guid_item: [0; 16],
            h_balloon_icon: 0,
        }
    }

    unsafe extern "system" fn wnd_proc(
        hwnd: isize,
        msg: u32,
        wparam: usize,
        lparam: isize,
    ) -> isize {
        let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const mpsc::Sender<TrayCommand>;
        match msg {
            WM_TRAY if !ptr.is_null() => {
                let tx = &*ptr;
                let event = (lparam as u32) & 0xFFFF;
                match event {
                    WM_LBUTTONUP | WM_LBUTTONDBLCLK => {
                        let _ = tx.send(TrayCommand::Toggle);
                    }
                    WM_RBUTTONUP => {
                        let menu = CreatePopupMenu();
                        if menu != 0 {
                            let toggle_lbl = wide("Показать / Скрыть");
                            let quit_lbl = wide("Выход");
                            AppendMenuW(menu, MF_STRING, ID_TOGGLE, toggle_lbl.as_ptr());
                            AppendMenuW(menu, MF_STRING, ID_QUIT, quit_lbl.as_ptr());
                            let mut pt = Point { x: 0, y: 0 };
                            GetCursorPos(&mut pt);
                            SetForegroundWindow(hwnd);
                            let cmd = TrackPopupMenu(
                                menu,
                                TPM_RIGHTALIGN | TPM_BOTTOMALIGN | TPM_RETURNCMD,
                                pt.x,
                                pt.y,
                                0,
                                hwnd,
                                null(),
                            );
                            DestroyMenu(menu);
                            if cmd as usize == ID_TOGGLE {
                                let _ = tx.send(TrayCommand::Toggle);
                            } else if cmd as usize == ID_QUIT {
                                let _ = tx.send(TrayCommand::Quit);
                            }
                        }
                    }
                    _ => {}
                }
                0
            }
            WM_COMMAND if !ptr.is_null() => {
                let tx = &*ptr;
                match wparam & 0xFFFF {
                    ID_TOGGLE => {
                        let _ = tx.send(TrayCommand::Toggle);
                    }
                    ID_QUIT => {
                        let _ = tx.send(TrayCommand::Quit);
                    }
                    _ => {}
                }
                0
            }
            WM_CLOSE => {
                DestroyWindow(hwnd);
                0
            }
            WM_DESTROY => {
                let data = icon_data(hwnd, 0);
                Shell_NotifyIconW(NIM_DELETE, &data);
                if !ptr.is_null() {
                    drop(Box::from_raw(ptr as *mut mpsc::Sender<TrayCommand>));
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
                }
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wparam, lparam),
        }
    }

    pub fn spawn(tx: mpsc::Sender<TrayCommand>) -> isize {
        let (hwnd_tx, hwnd_rx) = mpsc::sync_channel(1);
        std::thread::spawn(move || unsafe {
            let h_instance = GetModuleHandleW(null());
            let class_name = wide("FrostDCTrayClass");
            let wc = WndClassExW {
                cb_size: std::mem::size_of::<WndClassExW>() as u32,
                style: 0,
                lpfn_wnd_proc: wnd_proc,
                cb_cls_extra: 0,
                cb_wnd_extra: 0,
                h_instance,
                h_icon: 0,
                h_cursor: 0,
                hbr_background: 0,
                lpsz_menu_name: null(),
                lpsz_class_name: class_name.as_ptr(),
                h_icon_sm: 0,
            };
            RegisterClassExW(&wc);
            let hwnd = CreateWindowExW(
                0,
                class_name.as_ptr(),
                class_name.as_ptr(),
                0,
                0,
                0,
                0,
                0,
                HWND_MESSAGE,
                0,
                h_instance,
                null(),
            );
            if hwnd == 0 {
                let _ = hwnd_tx.send(0);
                return;
            }
            let boxed = Box::into_raw(Box::new(tx)) as isize;
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, boxed);
            let mut h_icon = LoadIconW(h_instance, std::ptr::dangling::<u16>());
            if h_icon == 0 {
                h_icon = LoadIconW(0, IDI_APPLICATION);
            }
            let data = icon_data(hwnd, h_icon);
            Shell_NotifyIconW(NIM_ADD, &data);
            let _ = hwnd_tx.send(hwnd);

            let mut msg = Msg {
                hwnd: 0,
                message: 0,
                wparam: 0,
                lparam: 0,
                time: 0,
                pt: Point { x: 0, y: 0 },
            };
            while GetMessageW(&mut msg, 0, 0, 0) > 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        });
        hwnd_rx.recv().unwrap_or(0)
    }

    pub fn shutdown(hwnd: isize) {
        unsafe {
            PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
    }

    pub fn notify(hwnd: isize, title: &str, body: &str) {
        let mut data = icon_data(hwnd, 0);
        data.u_flags = NIF_INFO;
        data.dw_info_flags = NIIF_INFO;
        for (i, ch) in title.encode_utf16().enumerate().take(63) {
            data.sz_info_title[i] = ch;
        }
        for (i, ch) in body.encode_utf16().enumerate().take(255) {
            data.sz_info[i] = ch;
        }
        unsafe {
            Shell_NotifyIconW(NIM_MODIFY, &data);
        }
    }
}
