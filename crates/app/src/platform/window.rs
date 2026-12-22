//! The window recorded in window mode: the foreground window when the hotkey is pressed.

use recwren_core::geometry::Rect;
use windows::Win32::Foundation::{CloseHandle, HWND, RECT};
use windows::Win32::Graphics::Dwm::{DWMWA_EXTENDED_FRAME_BOUNDS, DwmGetWindowAttribute};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTONEAREST, MonitorFromWindow};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible,
};
use windows::core::PWSTR;

use super::monitor::{self, Monitor};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Window(isize);

pub enum Seen {
    Closed,
    Minimized,
    /// Bounds without the invisible resize border, in physical pixels, and the monitor holding most of it.
    Shown {
        bounds: Rect,
        monitor: Monitor,
    },
}

const SHELL_CLASSES: [&str; 4] = ["Progman", "WorkerW", "Shell_TrayWnd", "Shell_SecondaryTrayWnd"];

impl Window {
    fn hwnd(self) -> HWND {
        HWND(self.0 as _)
    }

    /// The foreground window, unless it is the desktop, the taskbar or one of ours.
    pub fn foreground() -> Option<Window> {
        unsafe {
            let hwnd = GetForegroundWindow();
            if hwnd.is_invalid() || !IsWindowVisible(hwnd).as_bool() {
                return None;
            }
            let mut pid = 0;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == GetCurrentProcessId() {
                return None;
            }
            let mut class = [0u16; 64];
            let len = GetClassNameW(hwnd, &mut class) as usize;
            let class = String::from_utf16_lossy(&class[..len]);
            if SHELL_CLASSES.contains(&class.as_str()) {
                return None;
            }
            Some(Window(hwnd.0 as isize))
        }
    }

    pub fn title(self) -> String {
        let mut text = [0u16; 256];
        let len = unsafe { GetWindowTextW(self.hwnd(), &mut text) }.max(0) as usize;
        String::from_utf16_lossy(&text[..len])
    }

    pub fn look(self) -> Seen {
        let hwnd = self.hwnd();
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() {
                return Seen::Closed;
            }
            // A hidden window, e.g. one closed to the tray, would otherwise show what is behind it.
            if IsIconic(hwnd).as_bool() || !IsWindowVisible(hwnd).as_bool() {
                return Seen::Minimized;
            }
            let mut r = RECT::default();
            if DwmGetWindowAttribute(
                hwnd,
                DWMWA_EXTENDED_FRAME_BOUNDS,
                (&mut r as *mut RECT).cast(),
                size_of::<RECT>() as u32,
            )
            .is_err()
            {
                return Seen::Closed;
            }
            match monitor::from_handle(MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST)) {
                Some(monitor) => Seen::Shown {
                    bounds: Rect::new(r.left, r.top, r.right, r.bottom),
                    monitor,
                },
                None => Seen::Minimized,
            }
        }
    }

    /// The program's file name without extension, e.g. "chrome"; window titles may hold private data.
    pub fn app_name(self) -> String {
        unsafe {
            let mut pid = 0;
            GetWindowThreadProcessId(self.hwnd(), Some(&mut pid));
            let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return String::new();
            };
            let mut buffer = [0u16; 1024];
            let mut len = buffer.len() as u32;
            let ok = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, PWSTR(buffer.as_mut_ptr()), &mut len);
            let _ = CloseHandle(process);
            if ok.is_err() {
                return String::new();
            }
            let path = String::from_utf16_lossy(&buffer[..len as usize]);
            std::path::Path::new(&path)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default()
        }
    }
}
