//! On-screen recording signals: a red frame around the recorded area that starts with a thicker
//! flash, and a one-second start tip. They run on their own thread and are excluded from capture.

use std::cell::RefCell;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use recwren_core::geometry::{Rect, frame_strips};
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

const WM_AREA: u32 = WM_APP + 1;
const FLASH_MS: u32 = 300;
const TIP_MS: u32 = 1000;
const RED: COLORREF = COLORREF(0x0023_11e8);
const TIP_BACK: COLORREF = COLORREF(0x0020_2020);

thread_local! {
    static TIP: RefCell<Option<(Vec<u16>, HFONT)>> = const { RefCell::new(None) };
}

pub struct Signals {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
    area: Arc<Mutex<Option<Rect>>>,
    last: Option<Rect>,
}

impl Signals {
    /// `frame` is false where Windows draws its own capture border (Windows 10). An empty `tip`
    /// shows no tip.
    pub fn show(area: Rect, frame: bool, tip: String) -> Option<Signals> {
        let shared = Arc::new(Mutex::new(Some(area)));
        let (ready, started) = mpsc::channel();
        let thread = std::thread::spawn({
            let shared = shared.clone();
            move || unsafe { run(&shared, frame, &tip, ready) }
        });
        let thread_id = started.recv().ok()?;
        Some(Signals {
            thread_id,
            thread: Some(thread),
            area: shared,
            last: Some(area),
        })
    }

    /// Moves the frame to `area` in virtual-desktop pixels, or hides it for None.
    pub fn follow(&mut self, area: Option<Rect>) {
        if area == self.last {
            return;
        }
        self.last = area;
        if let Ok(mut shared) = self.area.lock() {
            *shared = area;
        }
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_AREA, WPARAM(0), LPARAM(0));
        }
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn win(r: Rect) -> RECT {
    RECT {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

/// The monitor holding most of `area` and its DPI.
unsafe fn monitor_of(area: Rect) -> (Rect, i32) {
    unsafe {
        let monitor = MonitorFromRect(&win(area), MONITOR_DEFAULTTONEAREST);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let (mut x, mut y) = (96, 96);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        let m = info.rcMonitor;
        (Rect::new(m.left, m.top, m.right, m.bottom), x.max(96) as i32)
    }
}

unsafe fn popup(class: PCWSTR, instance: HINSTANCE, alpha: u8) -> Option<HWND> {
    unsafe {
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED,
            class,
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
        )
        .ok()?;
        let _ = SetLayeredWindowAttributes(window, COLORREF(0), alpha, LWA_ALPHA);
        let _ = SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE);
        Some(window)
    }
}

unsafe fn place_frame(strips: &[HWND], area: Option<Rect>, thin: bool) {
    unsafe {
        let Some(area) = area else {
            for &strip in strips {
                let _ = ShowWindow(strip, SW_HIDE);
            }
            return;
        };
        let (bounds, dpi) = monitor_of(area);
        let thickness = (2 * dpi / 96).max(2) * if thin { 1 } else { 3 };
        for (&strip, r) in strips.iter().zip(frame_strips(area, bounds, thickness)) {
            let _ = SetWindowPos(
                strip,
                Some(HWND_TOPMOST),
                r.left,
                r.top,
                r.width(),
                r.height(),
                SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
        }
    }
}

unsafe fn show_tip(area: Rect, text: &str, instance: HINSTANCE) -> Option<HWND> {
    unsafe {
        let (_, dpi) = monitor_of(area);
        let font = CreateFontW(
            -(15 * dpi / 96),
            0,
            0,
            0,
            FW_SEMIBOLD.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        );
        let mut text: Vec<u16> = text.encode_utf16().collect();
        let dc = GetDC(None);
        let old = SelectObject(dc, font.into());
        let mut size = RECT::default();
        DrawTextW(dc, &mut text, &mut size, DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(dc, old);
        ReleaseDC(None, dc);
        TIP.set(Some((text, font)));
        let pad = 12 * dpi / 96;
        let width = (size.right + 2 * pad).min(area.width());
        let height = size.bottom + pad;
        let window = popup(w!("RecwrenTip"), instance, 235)?;
        let _ = SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            (area.left + area.right - width) / 2,
            (area.top + area.bottom - height) / 2,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
        Some(window)
    }
}

unsafe extern "system" fn frame_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe { DefWindowProcW(window, message, wparam, lparam) }
}

unsafe extern "system" fn tip_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        if message != WM_PAINT {
            return DefWindowProcW(window, message, wparam, lparam);
        }
        let mut paint = PAINTSTRUCT::default();
        let dc = BeginPaint(window, &mut paint);
        let mut client = RECT::default();
        let _ = GetClientRect(window, &mut client);
        let back = CreateSolidBrush(TIP_BACK);
        FillRect(dc, &client, back);
        let _ = DeleteObject(back.into());
        if let Some((mut text, font)) = TIP.with_borrow(Clone::clone) {
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00ff_ffff));
            let old = SelectObject(dc, font.into());
            DrawTextW(
                dc,
                &mut text,
                &mut client,
                DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS,
            );
            SelectObject(dc, old);
        }
        let _ = EndPaint(window, &paint);
        LRESULT(0)
    }
}

unsafe fn register(class: PCWSTR, proc_: WNDPROC, instance: HINSTANCE, background: HBRUSH) {
    let class = WNDCLASSW {
        lpfnWndProc: proc_,
        hInstance: instance,
        lpszClassName: class,
        hbrBackground: background,
        ..Default::default()
    };
    // Registered once per process; the frame brush lives as long as the class.
    if unsafe { RegisterClassW(&class) } == 0 && !background.is_invalid() {
        let _ = unsafe { DeleteObject(background.into()) };
    }
}

unsafe fn run(shared: &Mutex<Option<Rect>>, frame: bool, tip: &str, ready: Sender<u32>) {
    unsafe {
        let mut message = MSG::default();
        let _ = PeekMessageW(&mut message, None, 0, 0, PM_NOREMOVE);
        let _ = ready.send(GetCurrentThreadId());
        let instance: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        register(w!("RecwrenFrame"), Some(frame_proc), instance, CreateSolidBrush(RED));
        register(w!("RecwrenTip"), Some(tip_proc), instance, HBRUSH::default());
        let area = shared.lock().ok().and_then(|a| *a);
        let strips: Vec<HWND> = if frame {
            (0..4)
                .filter_map(|_| popup(w!("RecwrenFrame"), instance, 255))
                .collect()
        } else {
            Vec::new()
        };
        let mut thin = false;
        place_frame(&strips, area, thin);
        let flash = SetTimer(None, 0, FLASH_MS, None);
        let mut tip_window = area
            .filter(|_| !tip.is_empty())
            .and_then(|a| show_tip(a, tip, instance));
        let tip_timer = SetTimer(None, 0, TIP_MS, None);
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let id = message.wParam.0;
            match message.message {
                WM_AREA if message.hwnd.is_invalid() => {
                    place_frame(&strips, shared.lock().ok().and_then(|a| *a), thin);
                }
                WM_TIMER if message.hwnd.is_invalid() && id == flash => {
                    let _ = KillTimer(None, flash);
                    thin = true;
                    place_frame(&strips, shared.lock().ok().and_then(|a| *a), thin);
                }
                WM_TIMER if message.hwnd.is_invalid() && id == tip_timer => {
                    let _ = KillTimer(None, tip_timer);
                    if let Some(window) = tip_window.take() {
                        let _ = DestroyWindow(window);
                    }
                }
                _ => {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
        for window in strips.into_iter().chain(tip_window) {
            let _ = DestroyWindow(window);
        }
        if let Some((_, font)) = TIP.take() {
            let _ = DeleteObject(font.into());
        }
    }
}
