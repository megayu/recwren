use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, LPARAM, WPARAM};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, PostMessageW, WM_APP};
use windows::core::{PCWSTR, w};

pub const WINDOW_CLASS: PCWSTR = w!("Recwren.Tray");
/// Sent by a second launch: the running instance opens its settings window.
pub const WM_SHOW_SETTINGS: u32 = WM_APP + 1;

pub struct Guard(HANDLE);

impl Drop for Guard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Returns `None` after notifying the instance that is already running.
pub fn acquire() -> Option<Guard> {
    unsafe {
        let mutex = CreateMutexW(None, false, w!(r"Local\Recwren.Instance")).ok()?;
        if GetLastError() != ERROR_ALREADY_EXISTS {
            return Some(Guard(mutex));
        }
        let _ = CloseHandle(mutex);
        if let Ok(window) = FindWindowW(WINDOW_CLASS, None) {
            let _ = PostMessageW(Some(window), WM_SHOW_SETTINGS, WPARAM(0), LPARAM(0));
        }
        None
    }
}
