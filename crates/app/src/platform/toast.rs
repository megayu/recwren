//! The notice after a recording: a small topmost box above the tray that never takes focus, closes by
//! itself and, when clicked, shows the video in Explorer. It is excluded from screen capture.

use std::cell::RefCell;
use std::path::PathBuf;

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

const BACK: COLORREF = COLORREF(0x0020_2020);
const TITLE: COLORREF = COLORREF(0x00ff_ffff);
const DETAIL: COLORREF = COLORREF(0x00c8_c8c8);

struct Toast {
    window: HWND,
    title: Vec<u16>,
    detail: Vec<u16>,
    file: Option<PathBuf>,
    title_font: HFONT,
    font: HFONT,
    pad: i32,
    title_height: i32,
}

thread_local! {
    static TOAST: RefCell<Option<Toast>> = const { RefCell::new(None) };
}

/// Segoe UI `height` pixels high; also used by the other popups.
pub(super) fn font(height: i32, weight: FONT_WEIGHT) -> HFONT {
    unsafe {
        CreateFontW(
            -height,
            0,
            0,
            0,
            weight.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        )
    }
}

pub(super) fn measure(dc: HDC, font: HFONT, text: &mut [u16]) -> (i32, i32) {
    unsafe {
        let old = SelectObject(dc, font.into());
        let mut r = RECT::default();
        DrawTextW(dc, text, &mut r, DT_CALCRECT | DT_NOPREFIX);
        SelectObject(dc, old);
        (r.right, r.bottom)
    }
}

pub fn close() {
    if let Some(toast) = TOAST.take() {
        unsafe {
            let _ = DestroyWindow(toast.window);
            let _ = DeleteObject(toast.title_font.into());
            let _ = DeleteObject(toast.font.into());
        }
    }
}

/// Shows `title` over `detail` (may hold line breaks) for `ms` milliseconds on the monitor under
/// the cursor, replacing any notice still open. Must run on a thread with a message loop.
pub fn show(title: &str, detail: &str, file: Option<PathBuf>, ms: u32) {
    close();
    unsafe {
        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut dpi, mut unused) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi, &mut unused);
        let scale = |v: i32| v * dpi.max(96) as i32 / 96;
        let mut toast = Toast {
            window: HWND::default(),
            title: title.encode_utf16().collect(),
            detail: detail.encode_utf16().collect(),
            file,
            title_font: font(scale(15), FW_SEMIBOLD),
            font: font(scale(13), FW_NORMAL),
            pad: scale(14),
            title_height: 0,
        };
        let dc = GetDC(None);
        let (title_width, title_height) = measure(dc, toast.title_font, &mut toast.title);
        let (detail_width, detail_height) = measure(dc, toast.font, &mut toast.detail);
        ReleaseDC(None, dc);
        toast.title_height = title_height;
        let width = (title_width.max(detail_width).max(scale(220)) + 2 * toast.pad).min(scale(520));
        let height = title_height + scale(6) + detail_height + 2 * toast.pad;
        let instance: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc_),
            hInstance: instance,
            lpszClassName: w!("RecwrenToast"),
            hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
            ..Default::default()
        });
        let Ok(window) = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED,
            w!("RecwrenToast"),
            None,
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        ) else {
            let _ = DeleteObject(toast.title_font.into());
            let _ = DeleteObject(toast.font.into());
            return;
        };
        toast.window = window;
        TOAST.set(Some(toast));
        let _ = SetLayeredWindowAttributes(window, COLORREF(0), 240, LWA_ALPHA);
        let _ = SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE);
        let work = info.rcWork;
        let margin = scale(12);
        let _ = SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            work.right - margin - width,
            work.bottom - margin - height,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        SetTimer(Some(window), 1, ms, None);
    }
}

fn reveal(file: &std::path::Path) {
    let path = file.to_string_lossy().replace('/', "\\");
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            w!("explorer.exe"),
            &HSTRING::from(format!("/select,\"{path}\"")),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

unsafe fn paint(window: HWND) {
    unsafe {
        let mut ps = PAINTSTRUCT::default();
        let dc = BeginPaint(window, &mut ps);
        let mut client = RECT::default();
        let _ = GetClientRect(window, &mut client);
        let back = CreateSolidBrush(BACK);
        FillRect(dc, &client, back);
        let _ = DeleteObject(back.into());
        TOAST.with_borrow(|toast| {
            let Some(t) = toast else { return };
            SetBkMode(dc, TRANSPARENT);
            let mut r = RECT {
                left: t.pad,
                top: t.pad,
                right: client.right - t.pad,
                bottom: client.bottom - t.pad,
            };
            let format = DT_NOPREFIX | DT_END_ELLIPSIS;
            let old = SelectObject(dc, t.title_font.into());
            SetTextColor(dc, TITLE);
            DrawTextW(dc, &mut t.title.clone(), &mut r, format | DT_SINGLELINE);
            r.top += t.title_height + t.pad * 3 / 7;
            SelectObject(dc, t.font.into());
            SetTextColor(dc, DETAIL);
            DrawTextW(dc, &mut t.detail.clone(), &mut r, format);
            SelectObject(dc, old);
        });
        let _ = EndPaint(window, &ps);
    }
}

unsafe extern "system" fn proc_(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match message {
            WM_PAINT => paint(window),
            WM_MOUSEACTIVATE => return LRESULT(MA_NOACTIVATE as isize),
            WM_LBUTTONUP => {
                if let Some(file) = TOAST.with_borrow(|t| t.as_ref().and_then(|t| t.file.clone())) {
                    reveal(&file);
                }
                close();
            }
            WM_TIMER => close(),
            _ => return DefWindowProcW(window, message, wparam, lparam),
        }
        LRESULT(0)
    }
}
