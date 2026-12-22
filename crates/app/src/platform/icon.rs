use windows::Win32::Foundation::HINSTANCE;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, HICON, IMAGE_ICON, LR_DEFAULTCOLOR, LoadImageW, SM_CXSMICON,
};
use windows::core::PCWSTR;

/// Icon group ids written by build.rs from `icons/app.ico` and `icons/idle.ico`.
pub const APP: u16 = 1;
const IDLE: u16 = 2;

pub fn resource(id: u16) -> PCWSTR {
    PCWSTR(usize::from(id) as *const u16)
}

/// The tray icon at the small icon size; its center dot is red while recording.
pub fn tray_icon(recording: bool) -> Option<HICON> {
    let size = unsafe { GetSystemMetrics(SM_CXSMICON) }.max(16);
    let id = if recording { APP } else { IDLE };
    unsafe {
        let module = GetModuleHandleW(None).ok()?;
        let icon = LoadImageW(
            Some(HINSTANCE(module.0)),
            resource(id),
            IMAGE_ICON,
            size,
            size,
            LR_DEFAULTCOLOR,
        )
        .ok()?;
        Some(HICON(icon.0))
    }
}
