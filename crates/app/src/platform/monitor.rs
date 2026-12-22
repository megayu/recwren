use recwren_core::geometry::{Rect, exclude_taskbar, taskbar_edge};
use windows::Win32::Foundation::{HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    DISPLAY_DEVICEW, EnumDisplayDevicesW, GetMonitorInfoW, HMONITOR, MONITOR_DEFAULTTONEAREST, MONITORINFO,
    MONITORINFOEXW, MonitorFromPoint, MonitorFromWindow,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EDD_GET_DEVICE_INTERFACE_NAME, FindWindowExW, GetCursorPos, GetWindowRect,
};
use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CMONITORS};
use windows::core::{PCWSTR, w};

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

/// Stable identity of the display on `monitor`: the device interface path, not its number.
pub fn device_path(monitor: &Monitor) -> String {
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    unsafe {
        if !GetMonitorInfoW(monitor.handle, &mut info.monitorInfo).as_bool() {
            return String::new();
        }
        let mut device = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        if !EnumDisplayDevicesW(
            PCWSTR(info.szDevice.as_ptr()),
            0,
            &mut device,
            EDD_GET_DEVICE_INTERFACE_NAME,
        )
        .as_bool()
        {
            return String::new();
        }
        let len = device
            .DeviceID
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(device.DeviceID.len());
        String::from_utf16_lossy(&device.DeviceID[..len])
    }
}

pub fn containing(area: Rect) -> Option<Monitor> {
    let center = POINT {
        x: (area.left + area.right) / 2,
        y: (area.top + area.bottom) / 2,
    };
    from_handle(unsafe { MonitorFromPoint(center, MONITOR_DEFAULTTONEAREST) })
}

/// The display number shown in Windows display settings, when more than one monitor is attached.
pub fn number(monitor: &Monitor) -> Option<u32> {
    if unsafe { GetSystemMetrics(SM_CMONITORS) } < 2 {
        return None;
    }
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    unsafe { GetMonitorInfoW(monitor.handle, &mut info.monitorInfo).ok().ok()? };
    let len = info
        .szDevice
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(info.szDevice.len());
    let name = String::from_utf16_lossy(&info.szDevice[..len]);
    let digits = name.len() - name.trim_end_matches(|c: char| c.is_ascii_digit()).len();
    name[name.len() - digits..].parse().ok()
}
