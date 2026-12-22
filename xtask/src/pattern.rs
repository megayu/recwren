//! Full-screen test pattern for the recording check: a frame counter as a barcode plus known colour patches.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;

use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::w;

pub const BITS: u32 = 16;
pub const CELL: i32 = 40;
pub const BAR_Y: i32 = 40;
pub const PATCH_Y: i32 = 120;
pub const PATCH: i32 = 80;
pub const PATCHES: [(u8, u8, u8); 6] = [
    (255, 0, 0),
    (0, 255, 0),
    (0, 0, 255),
    (255, 255, 255),
    (0, 0, 0),
    (128, 128, 128),
];
pub const BACKGROUND: (u8, u8, u8) = (64, 64, 64);
pub const FLASH_Y: i32 = 260;
pub const FLASH: i32 = 200;

/// Centre of barcode cell `bit` (most significant first) in monitor pixels.
pub fn bit_center(bit: u32) -> (i32, i32) {
    (CELL + bit as i32 * CELL + CELL / 2, BAR_Y + CELL / 2)
}

pub fn patch_center(index: usize) -> (i32, i32) {
    (CELL + index as i32 * (PATCH + 20) + PATCH / 2, PATCH_Y + PATCH / 2)
}

pub fn flash_center() -> (i32, i32) {
    (CELL + FLASH / 2, FLASH_Y + FLASH / 2)
}

static COUNTER: AtomicU32 = AtomicU32::new(0);
static FLASHING: AtomicBool = AtomicBool::new(false);

/// The frame counter the pattern shows now, or shows next.
pub fn counter() -> u32 {
    COUNTER.load(Ordering::Relaxed)
}

pub struct Pattern {
    window: isize,
    thread: Option<JoinHandle<()>>,
}

impl Pattern {
    /// Covers `monitor` (physical pixels) with a topmost window repainted at the timer rate.
    pub fn show(monitor: RECT) -> Pattern {
        let (tx, rx) = mpsc::channel();
        let thread = std::thread::spawn(move || unsafe {
            let instance = GetModuleHandleW(None).unwrap_or_default();
            let class = WNDCLASSW {
                lpfnWndProc: Some(proc_),
                hInstance: instance.into(),
                lpszClassName: w!("RecwrenTestPattern"),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                ..Default::default()
            };
            RegisterClassW(&class);
            let window = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                w!("RecwrenTestPattern"),
                w!("Recwren test pattern"),
                WS_POPUP | WS_VISIBLE,
                monitor.left,
                monitor.top,
                monitor.right - monitor.left,
                monitor.bottom - monitor.top,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .unwrap_or_default();
            SetTimer(Some(window), 1, 1, None);
            let _ = tx.send(window.0 as isize);
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                DispatchMessageW(&msg);
            }
        });
        let window = rx.recv().unwrap_or(0);
        Pattern {
            window,
            thread: Some(thread),
        }
    }
}

impl Pattern {
    pub fn window(&self) -> HWND {
        HWND(self.window as *mut _)
    }

    /// Turns the flash square white or black right away.
    pub fn flash(&self, on: bool) {
        FLASHING.store(on, Ordering::Relaxed);
        unsafe {
            let _ = InvalidateRect(Some(self.window()), None, false);
        }
    }
}

impl Drop for Pattern {
    fn drop(&mut self) {
        unsafe {
            let _ = PostMessageW(Some(HWND(self.window as *mut _)), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Consecutive Gray codes differ in one bit, so a frame captured mid-paint still shows the old or the new value.
fn gray(value: u32) -> u32 {
    value ^ (value >> 1)
}

pub fn from_gray(mut code: u32) -> u32 {
    let mut shift = code >> 1;
    while shift != 0 {
        code ^= shift;
        shift >>= 1;
    }
    code
}

fn fill(dc: HDC, left: i32, top: i32, size: (i32, i32), (r, g, b): (u8, u8, u8)) {
    unsafe {
        let brush = CreateSolidBrush(COLORREF(u32::from(r) | (u32::from(g) << 8) | (u32::from(b) << 16)));
        let rect = RECT {
            left,
            top,
            right: left + size.0,
            bottom: top + size.1,
        };
        FillRect(dc, &rect, brush);
        let _ = DeleteObject(brush.into());
    }
}

unsafe extern "system" fn proc_(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match message {
            WM_TIMER => {
                COUNTER.fetch_add(1, Ordering::Relaxed);
                let _ = InvalidateRect(Some(window), None, false);
                LRESULT(0)
            }
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(window, &mut ps);
                let mut client = RECT::default();
                let _ = GetClientRect(window, &mut client);
                let _ = ExcludeClipRect(dc, CELL, BAR_Y, CELL + BITS as i32 * CELL, BAR_Y + CELL);
                for i in 0..PATCHES.len() as i32 {
                    let left = CELL + i * (PATCH + 20);
                    let _ = ExcludeClipRect(dc, left, PATCH_Y, left + PATCH, PATCH_Y + PATCH);
                }
                let _ = ExcludeClipRect(dc, CELL, FLASH_Y, CELL + FLASH, FLASH_Y + FLASH);
                fill(dc, 0, 0, (client.right, client.bottom), BACKGROUND);
                let _ = SelectClipRgn(dc, None);
                let value = gray(COUNTER.load(Ordering::Relaxed));
                for bit in 0..BITS {
                    let on = value >> (BITS - 1 - bit) & 1 == 1;
                    let color = if on { (255, 255, 255) } else { (0, 0, 0) };
                    fill(dc, CELL + bit as i32 * CELL, BAR_Y, (CELL, CELL), color);
                }
                for (i, &color) in PATCHES.iter().enumerate() {
                    fill(dc, CELL + i as i32 * (PATCH + 20), PATCH_Y, (PATCH, PATCH), color);
                }
                let flash = if FLASHING.load(Ordering::Relaxed) {
                    (255, 255, 255)
                } else {
                    (0, 0, 0)
                };
                fill(dc, CELL, FLASH_Y, (FLASH, FLASH), flash);
                let _ = EndPaint(window, &ps);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}
