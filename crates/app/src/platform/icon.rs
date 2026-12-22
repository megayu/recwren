use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{MONITOR_DEFAULTTOPRIMARY, MonitorFromPoint};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, GetDpiForWindow, GetSystemMetricsForDpi, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, HICON, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, SM_CXICON, SM_CXSMICON,
    SYSTEM_METRICS_INDEX, SendMessageW, WM_SETICON,
};
use windows::core::PCWSTR;

/// Icon group ids written by build.rs from `icons/app.ico` and `icons/idle.ico`.
const APP: u16 = 1;
const IDLE: u16 = 2;

/// The tray icon for the primary monitor's DPI; its center dot is red while recording.
pub fn tray_icon(recording: bool) -> Option<HICON> {
    let mut dpi = (96, 96);
    unsafe {
        let monitor = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        let _ = GetDpiForMonitor(monitor, MDT_EFFECTIVE_DPI, &mut dpi.0, &mut dpi.1);
    }
    load(if recording { APP } else { IDLE }, SM_CXSMICON, dpi.0)
}

/// Sets the title bar and taskbar icons for the window's DPI, or removes them; replaced icons are destroyed.
pub fn set_window_icons(window: HWND, show: bool) {
    let dpi = unsafe { GetDpiForWindow(window) };
    for (kind, metric) in [(ICON_SMALL, SM_CXSMICON), (ICON_BIG, SM_CXICON)] {
        let icon = if show { load(APP, metric, dpi) } else { None };
        let new = LPARAM(icon.map_or(0, |icon| icon.0 as isize));
        let old = unsafe { SendMessageW(window, WM_SETICON, Some(WPARAM(kind as usize)), Some(new)) };
        if old.0 != 0 {
            let _ = unsafe { DestroyIcon(HICON(old.0 as _)) };
        }
    }
}

fn load(id: u16, metric: SYSTEM_METRICS_INDEX, dpi: u32) -> Option<HICON> {
    unsafe {
        let size = GetSystemMetricsForDpi(metric, dpi);
        let module = GetModuleHandleW(None).ok()?;
        let name = PCWSTR(usize::from(id) as *const u16);
        let icon = LoadImageW(Some(HINSTANCE(module.0)), name, IMAGE_ICON, size, size, LR_DEFAULTCOLOR).ok()?;
        Some(HICON(icon.0))
    }
}
