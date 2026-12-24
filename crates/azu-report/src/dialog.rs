//! Native Windows preview window: lists exactly what will be sent, with
//! "傳送" / "不要" buttons and a "以後自動傳送" check box. Same window for all
//! five programs (the mpv helper uses it too), so it does not depend on Slint,
//! egui, Tauri or GPUI.

use crate::report::Report;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decision {
    pub send: bool,
    pub always: bool,
}

pub const PRIVACY: &str = "只傳程式版本、錯誤發生在程式的哪一行、Windows 版本和硬體型號，不傳檔名、路徑或任何你輸入的內容；伺服器不存 IP。";

/// The text shown in the preview box (also used by tests and screenshots).
pub fn preview_text(reports: &[Report]) -> String {
    let mut s = String::new();
    for (i, r) in reports.iter().enumerate() {
        if reports.len() > 1 {
            s.push_str(&format!("── 第 {} 份，共 {} 份 ──\r\n", i + 1, reports.len()));
        }
        for (k, v) in r.preview_rows() {
            s.push_str(&format!("{k}：{v}\r\n"));
        }
        s.push_str("\r\n");
    }
    s
}

pub fn heading(display_name: &str, reports: &[Report]) -> String {
    let panics = reports.iter().filter(|r| r.kind == "panic").count();
    let exits = reports.iter().filter(|r| r.kind == "abnormal_exit").count();
    let errors = reports.iter().filter(|r| r.kind == "error").count();
    let mut parts = Vec::new();
    if panics > 0 {
        parts.push(format!("閃退 {panics} 次"));
    }
    if exits > 0 {
        parts.push(format!("非正常結束 {exits} 次"));
    }
    if errors > 0 {
        parts.push(format!("出錯 {errors} 次"));
    }
    format!(
        "{display_name}之前{}。要把下面這些內容傳給開發者、幫忙修正嗎？下面就是全部要傳的內容。",
        parts.join("、")
    )
}

#[cfg(windows)]
pub fn show(display_name: &str, reports: &[Report]) -> Option<Decision> {
    win::show(display_name, reports)
}

#[cfg(not(windows))]
pub fn show(_display_name: &str, _reports: &[Report]) -> Option<Decision> {
    None
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::cell::Cell;
    use windows_sys::Win32::Foundation::*;
    use windows_sys::Win32::Graphics::Gdi::*;
    use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    use windows_sys::Win32::UI::WindowsAndMessaging::*;

    const ID_SEND: i32 = 1; // IDOK
    const ID_NO: i32 = 2; // IDCANCEL
    const ID_ALWAYS: i32 = 100;
    const CLASS: &str = "AzuReportPreview";

    thread_local! {
        static RESULT: Cell<Option<Decision>> = const { Cell::new(None) };
        static CHECK: Cell<HWND> = const { Cell::new(std::ptr::null_mut()) };
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn checked() -> bool {
        let h = CHECK.with(|c| c.get());
        !h.is_null() && unsafe { SendMessageW(h, BM_GETCHECK, 0, 0) } == 1 /* BST_CHECKED */
    }

    unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        match msg {
            WM_COMMAND => {
                let id = (wp & 0xffff) as i32;
                if id == ID_SEND || id == ID_NO {
                    RESULT.with(|r| r.set(Some(Decision { send: id == ID_SEND, always: id == ID_SEND && checked() })));
                    DestroyWindow(hwnd);
                }
                0
            }
            WM_CLOSE => {
                RESULT.with(|r| r.set(Some(Decision { send: false, always: false })));
                DestroyWindow(hwnd);
                0
            }
            WM_CTLCOLORSTATIC => {
                // White background for labels and the read-only box.
                SetBkColor(wp as HDC, 0x00FF_FFFF);
                GetStockObject(WHITE_BRUSH) as LRESULT
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                0
            }
            _ => DefWindowProcW(hwnd, msg, wp, lp),
        }
    }

    /// Common Controls 6 (themed buttons) even when the host exe has no such
    /// manifest: borrow the one inside shell32.dll (resource 124), as
    /// WinForms' EnableVisualStyles does.
    unsafe fn activate_visual_styles() -> Option<usize> {
        use windows_sys::Win32::System::ApplicationInstallationAndServicing::*;
        use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
        let mut dir = [0u16; 260];
        let n = GetSystemDirectoryW(dir.as_mut_ptr(), dir.len() as u32) as usize;
        if n == 0 || n >= dir.len() {
            return None;
        }
        let mut path: Vec<u16> = dir[..n].to_vec();
        path.extend("\\shell32.dll\0".encode_utf16());
        let mut ctx: ACTCTXW = std::mem::zeroed();
        ctx.cbSize = std::mem::size_of::<ACTCTXW>() as u32;
        ctx.dwFlags = 8; // ACTCTX_FLAG_RESOURCE_NAME_VALID
        ctx.lpSource = path.as_ptr();
        ctx.lpResourceName = 124 as _;
        let h = CreateActCtxW(&ctx);
        if h == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut cookie = 0usize;
        if ActivateActCtx(h, &mut cookie) == 0 {
            return None;
        }
        Some(cookie)
    }

    pub fn show(display_name: &str, reports: &[Report]) -> Option<Decision> {
        if reports.is_empty() {
            return None;
        }
        RESULT.with(|r| r.set(None));
        let cookie = unsafe { activate_visual_styles() };
        let out = unsafe { show_inner(display_name, reports) };
        if let Some(c) = cookie {
            unsafe { windows_sys::Win32::System::ApplicationInstallationAndServicing::DeactivateActCtx(0, c) };
        }
        out
    }

    unsafe fn show_inner(display_name: &str, reports: &[Report]) -> Option<Decision> {
        {
            let hinst = GetModuleHandleW(std::ptr::null());
            let class = wide(CLASS);
            let wc = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                cbClsExtra: 0,
                cbWndExtra: 0,
                hInstance: hinst,
                hIcon: LoadIconW(hinst, 1 as _),
                hCursor: LoadCursorW(std::ptr::null_mut(), IDC_ARROW),
                hbrBackground: GetStockObject(WHITE_BRUSH) as HBRUSH,
                lpszMenuName: std::ptr::null(),
                lpszClassName: class.as_ptr(),
            };
            RegisterClassW(&wc);

            let dpi = GetDpiForSystem().max(96) as i32;
            let px = |v: i32| v * dpi / 96;
            let (cw, ch) = (px(580), px(520));
            let style = WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
            let mut rc = RECT { left: 0, top: 0, right: cw, bottom: ch };
            AdjustWindowRectEx(&mut rc, style, 0, WS_EX_DLGMODALFRAME);
            let (ww, wh) = (rc.right - rc.left, rc.bottom - rc.top);
            let x = (GetSystemMetrics(SM_CXSCREEN) - ww) / 2;
            let y = (GetSystemMetrics(SM_CYSCREEN) - wh) / 2;
            let title = wide(&format!("{display_name} － 錯誤回報"));
            let hwnd = CreateWindowExW(
                WS_EX_DLGMODALFRAME,
                class.as_ptr(),
                title.as_ptr(),
                style,
                x.max(0),
                y.max(0),
                ww,
                wh,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                hinst,
                std::ptr::null(),
            );
            if hwnd.is_null() {
                return None;
            }
            let face = wide("Microsoft JhengHei UI");
            let font = CreateFontW(
                -(10 * dpi / 72),
                0,
                0,
                0,
                FW_NORMAL as i32,
                0,
                0,
                0,
                DEFAULT_CHARSET as u32,
                OUT_DEFAULT_PRECIS as u32,
                CLIP_DEFAULT_PRECIS as u32,
                CLEARTYPE_QUALITY as u32,
                (DEFAULT_PITCH | FF_DONTCARE) as u32,
                face.as_ptr(),
            );
            let child = |cls: &str, text: &str, st: u32, x: i32, y: i32, w: i32, h: i32, id: i32, ex: u32| {
                let c = wide(cls);
                let t = wide(text);
                let h = CreateWindowExW(
                    ex,
                    c.as_ptr(),
                    t.as_ptr(),
                    WS_CHILD | WS_VISIBLE | st,
                    px(x),
                    px(y),
                    px(w),
                    px(h),
                    hwnd,
                    id as isize as HMENU,
                    hinst,
                    std::ptr::null(),
                );
                SendMessageW(h, WM_SETFONT, font as WPARAM, 1);
                h
            };
            child("STATIC", &heading(display_name, reports), 0, 16, 14, 548, 48, -1, 0);
            let edit = child(
                "EDIT",
                &preview_text(reports),
                (ES_MULTILINE | ES_READONLY | ES_AUTOVSCROLL) as u32 | WS_VSCROLL | WS_TABSTOP,
                16,
                66,
                548,
                290,
                -1,
                WS_EX_CLIENTEDGE,
            );
            let _ = edit;
            child("STATIC", PRIVACY, 0, 16, 366, 548, 44, -1, 0);
            child(
                "STATIC",
                "完整的錯誤紀錄只留在這台電腦的紀錄資料夾，不會傳出去。之後可以在設定的「錯誤回報」改選項。",
                0,
                16,
                412,
                548,
                40,
                -1,
                0,
            );
            let check = child("BUTTON", "以後自動傳送", BS_AUTOCHECKBOX as u32 | WS_TABSTOP, 16, 470, 240, 28, ID_ALWAYS, 0);
            CHECK.with(|c| c.set(check));
            let send = child("BUTTON", "傳送", BS_DEFPUSHBUTTON as u32 | WS_TABSTOP, 352, 466, 100, 34, ID_SEND, 0);
            child("BUTTON", "不要", BS_PUSHBUTTON as u32 | WS_TABSTOP, 464, 466, 100, 34, ID_NO, 0);

            ShowWindow(hwnd, SW_SHOWNORMAL);
            SetForegroundWindow(hwnd);
            windows_sys::Win32::UI::Input::KeyboardAndMouse::SetFocus(send);
            let mut msg: MSG = std::mem::zeroed();
            while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
                if IsDialogMessageW(hwnd, &msg) == 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            DeleteObject(font as HGDIOBJ);
            CHECK.with(|c| c.set(std::ptr::null_mut()));
        }
        RESULT.with(|r| r.take())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::report::{build, Hardware};

    #[test]
    fn preview_lists_every_sent_field() {
        let r = build("AzuMeowClean", "12.0.2", "panic", "E1203", r"krokiet\src\model.rs:214:9", "", &Hardware::unknown())
            .unwrap();
        let text = preview_text(std::slice::from_ref(&r));
        for v in [&r.app, &r.version, &r.kind, &r.code, &r.location, &r.os, &r.cpu, &r.gpu, &r.ram, &r.fingerprint] {
            assert!(text.contains(v.as_str()), "{v}");
        }
        assert!(heading("阿梓喵清", &[r]).contains("閃退 1 次"));
    }
}
