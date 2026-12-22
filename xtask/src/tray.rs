//! Checks that drive the tray app: startup (budget 6), the region picker hotkey (budget 8) and idle
//! counters over a long run (budgets 3 and 4).

use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{HANDLE, HWND};
use windows::Win32::System::Threading::{GetProcessIoCounters, GetProcessTimes, IO_COUNTERS};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, RegisterHotKey, UnregisterHotKey,
    VK_CONTROL, VK_ESCAPE, VK_MENU, VK_R, keybd_event,
};
use windows::Win32::UI::Shell::{NOTIFYICONIDENTIFIER, Shell_NotifyIconGetRect};
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, IsWindowVisible, SetCursorPos};
use windows::core::w;

use crate::Status;
use crate::recording::{self, filetime};

const STARTUP_LIMIT: Duration = Duration::from_millis(300);
const PICKER_RUNS: usize = 20;
const PICKER_LIMIT: Duration = Duration::from_millis(150);
/// Budget 3 allows 10 ms of CPU per idle minute.
const IDLE_CPU_PER_MINUTE: Duration = Duration::from_millis(10);

pub struct Tray {
    child: Child,
    pub config: PathBuf,
    pub startup: Duration,
}

impl Tray {
    /// Starts the tray with an INI that skips the first-run settings window and waits for its icon.
    pub fn start(exe: &Path, dir: &Path) -> Result<Tray, String> {
        let config = dir.join("recwren.ini");
        std::fs::write(&config, "[meta]\nversion=1\n").map_err(|e| format!("cannot write the INI: {e}"))?;
        let started = Instant::now();
        let child = Command::new(exe)
            .arg("--config")
            .arg(&config)
            .spawn()
            .map_err(|e| format!("cannot start recwren.exe: {e}"))?;
        let mut tray = Tray {
            child,
            config,
            startup: Duration::ZERO,
        };
        if wait_for(Duration::from_secs(5), || icon_shown().then_some(())).is_none() {
            return Err("the tray icon did not appear within 5 s".into());
        }
        tray.startup = started.elapsed();
        Ok(tray)
    }

    pub fn pid(&self) -> u32 {
        self.child.id()
    }

    /// Bytes read and written, and CPU time, so far.
    fn counters(&self) -> (u64, Duration) {
        let handle = HANDLE(self.child.as_raw_handle());
        unsafe {
            let mut io = IO_COUNTERS::default();
            let _ = GetProcessIoCounters(handle, &mut io);
            let (mut created, mut exited, mut kernel, mut user) = Default::default();
            let _ = GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user);
            (
                io.ReadTransferCount + io.WriteTransferCount,
                filetime(kernel) + filetime(user),
            )
        }
    }

    /// Closes the tray the way taskkill without /F does; an open settings window takes the first request.
    pub fn stop(mut self) -> Result<(), String> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut asked = Instant::now() - Duration::from_secs(1);
        while Instant::now() < deadline {
            if asked.elapsed() >= Duration::from_secs(1) {
                let _ = Command::new("taskkill")
                    .args(["/PID", &self.child.id().to_string()])
                    .stdout(Stdio::null())
                    .stderr(Stdio::null())
                    .status();
                asked = Instant::now();
            }
            if let Ok(Some(_)) = self.child.try_wait() {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Err("tray did not exit within 5 s after WM_CLOSE".into())
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if let Ok(None) = self.child.try_wait() {
            let _ = self.child.kill();
        }
    }
}

/// Polls every millisecond until `f` returns a value or the time is up.
pub fn wait_for<T>(timeout: Duration, mut f: impl FnMut() -> Option<T>) -> Option<T> {
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(v) = f() {
            return Some(v);
        }
        if Instant::now() > deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

fn icon_shown() -> bool {
    let Ok(window) = (unsafe { FindWindowW(w!("Recwren.Tray"), None) }) else {
        return false;
    };
    let id = NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: window,
        uID: 1,
        ..Default::default()
    };
    unsafe { Shell_NotifyIconGetRect(&id) }.is_ok()
}

pub fn startup(tray: &Tray) -> Result<String, String> {
    let detail = format!(
        "{} ms to tray icon (limit {} ms)",
        tray.startup.as_millis(),
        STARTUP_LIMIT.as_millis()
    );
    if tray.startup <= STARTUP_LIMIT {
        Ok(detail)
    } else {
        Err(detail)
    }
}

fn visible(class: windows::core::PCWSTR) -> Option<HWND> {
    unsafe { FindWindowW(class, None) }
        .ok()
        .filter(|w| unsafe { IsWindowVisible(*w) }.as_bool())
}

pub fn settings_window() -> Option<HWND> {
    visible(w!("RecwrenSettings"))
}

/// Whether another program, or a running tray, holds Ctrl+Alt+R.
fn region_hotkey_free() -> bool {
    unsafe {
        let free = RegisterHotKey(None, 0x7e00, MOD_CONTROL | MOD_ALT | MOD_NOREPEAT, u32::from(VK_R.0)).is_ok();
        if free {
            let _ = UnregisterHotKey(None, 0x7e00);
        }
        free
    }
}

/// Budget 8: p95 from pressing Ctrl+Alt+R to the picker window showing, with the tray running.
pub fn check_picker(exe: &Path, dir: &Path) -> Status {
    // Keys reach the foreground window unless a registered hotkey takes them.
    if !region_hotkey_free() {
        return Status::Skipped("Ctrl+Alt+R is held by another program".into());
    }
    let tray = match Tray::start(exe, dir) {
        Ok(t) => t,
        Err(e) => return Status::Failed(e),
    };
    if region_hotkey_free() {
        return Status::Failed("the tray did not register Ctrl+Alt+R".into());
    }
    let monitor = recording::primary_monitor();
    let center = ((monitor.left + monitor.right) / 2, (monitor.top + monitor.bottom) / 2);
    unsafe {
        let _ = SetCursorPos(center.0, center.1);
    }
    let mut times = Vec::new();
    let mut failure = None;
    for _ in 0..PICKER_RUNS {
        let started = Instant::now();
        unsafe {
            for vk in [VK_CONTROL, VK_MENU, VK_R] {
                keybd_event(vk.0 as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
            }
            for vk in [VK_R, VK_MENU, VK_CONTROL] {
                keybd_event(vk.0 as u8, 0, KEYEVENTF_KEYUP, 0);
            }
        }
        if wait_for(Duration::from_secs(3), || visible(w!("RecwrenRegionPicker"))).is_none() {
            failure = Some("the picker did not show within 3 s".to_string());
            break;
        }
        times.push(started.elapsed());
        std::thread::sleep(Duration::from_millis(300));
        recording::click(center);
        recording::key(VK_ESCAPE);
        if wait_for(Duration::from_secs(3), || {
            visible(w!("RecwrenRegionPicker")).is_none().then_some(())
        })
        .is_none()
        {
            failure = Some("Esc did not close the picker".to_string());
            break;
        }
        std::thread::sleep(Duration::from_millis(300));
    }
    let stopped = tray.stop();
    if let Some(f) = failure.or(stopped.err()) {
        return Status::Failed(f);
    }
    times.sort();
    let p95 = times[(times.len() * 95).div_ceil(100) - 1];
    let ms: Vec<u128> = times.iter().map(Duration::as_millis).collect();
    let detail = format!(
        "p95 {} ms over {} presses (limit {} ms); sorted {ms:?}",
        p95.as_millis(),
        times.len(),
        PICKER_LIMIT.as_millis()
    );
    if p95 <= PICKER_LIMIT {
        Status::Passed(detail)
    } else {
        Status::Failed(detail)
    }
}
/// Budgets 3 and 4 over a long run: an idle tray reads and writes nothing and barely uses the CPU
/// while the given work runs.
pub fn idle_during<T>(exe: &Path, dir: &Path, during: impl FnOnce() -> T) -> (Status, T) {
    let tray = match Tray::start(exe, dir) {
        Ok(t) => t,
        Err(e) => return (Status::Failed(e), during()),
    };
    std::thread::sleep(Duration::from_secs(2));
    let (io0, cpu0) = tray.counters();
    let started = Instant::now();
    let result = during();
    let minutes = started.elapsed().as_secs_f64() / 60.0;
    let (io1, cpu1) = tray.counters();
    let (io, cpu) = (io1 - io0, cpu1 - cpu0);
    let cpu_limit = IDLE_CPU_PER_MINUTE.mul_f64(minutes);
    let detail = format!(
        "{minutes:.1} min: {io} bytes read or written (limit 0), CPU {} ms (limit {} ms)",
        cpu.as_millis(),
        cpu_limit.as_millis()
    );
    let status = match tray.stop() {
        Err(e) => Status::Failed(e),
        Ok(()) if io == 0 && cpu <= cpu_limit => Status::Passed(detail),
        Ok(()) => Status::Failed(detail),
    };
    (status, result)
}
