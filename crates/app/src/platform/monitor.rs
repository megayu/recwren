use recwren_core::geometry::{Rect, exclude_taskbar, taskbar_edge};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO, MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetCursorPos, GetWindowRect};
use windows::core::w;

#[derive(Clone, Copy, Debug)]
pub struct Monitor {
    pub handle: HMONITOR,
    /// Physical pixels in virtual-desktop coordinates.
    pub rect: Rect,
}

unsafe impl Send for Monitor {}

fn rect(r: RECT) -> Rect {
    Rect::new(r.left, r.top, r.right, r.bottom)
}

pub fn under_cursor() -> Option<Monitor> {
    let mut point = POINT::default();
    unsafe { GetCursorPos(&mut point).ok()? };
    from_handle(unsafe { MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST) })
}

pub fn from_handle(handle: HMONITOR) -> Option<Monitor> {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    unsafe { GetMonitorInfoW(handle, &mut info).ok().ok()? };
    Some(Monitor {
        handle,
        rect: rect(info.rcMonitor),
    })
}

/// Area of `monitor` to record in desktop mode, in virtual-desktop coordinates.
pub fn desktop_area(monitor: &Monitor, include_taskbar: bool) -> Rect {
    if include_taskbar {
        return monitor.rect;
    }
    match taskbar_on(monitor).and_then(|taskbar| taskbar_edge(monitor.rect, taskbar)) {
        Some((edge, thickness)) => exclude_taskbar(monitor.rect, edge, thickness),
        None => monitor.rect,
    }
}

fn taskbar_on(monitor: &Monitor) -> Option<Rect> {
    for class in [w!("Shell_TrayWnd"), w!("Shell_SecondaryTrayWnd")] {
        let mut previous: Option<HWND> = None;
        unsafe {
            while let Ok(window) = FindWindowExW(None, previous, class, None) {
                if MonitorFromWindow(window, MONITOR_DEFAULTTONEAREST) == monitor.handle {
                    let mut r = RECT::default();
                    if GetWindowRect(window, &mut r).is_ok() {
                        return Some(rect(r));
                    }
                }
                previous = Some(window);
            }
        }
    }
    None
}
