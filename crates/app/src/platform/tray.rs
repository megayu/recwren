use std::cell::RefCell;
use std::time::Instant;

use recwren_core::cli::exit;
use recwren_core::geometry::Rect;
use recwren_core::hotkey::{Action, Hotkey};
use recwren_core::lang::Lang;
use recwren_core::recorder_state::{self, Command, Effect, Mode};
use recwren_core::settings::Settings;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NOTIFYICON_VERSION_4,
    NOTIFYICONDATAW, Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use super::recorder::{self, End, Outcome, Problem, Recording};
use super::settings_window::{self, Banner};
use super::{config, hotkey, icon, output, pick_region, region_picker, request_for, single_instance, toast};

const WM_TRAY: u32 = WM_APP + 2;
/// Posted by the recording thread when its file is closed; wparam is the session id.
const WM_RECORDING_ENDED: u32 = WM_APP + 3;
const TRAY_ID: u32 = 1;
const IDM_TASKBAR: usize = 1;
const IDM_OPEN_FOLDER: usize = 2;
const IDM_SETTINGS: usize = 3;
const IDM_EXIT: usize = 4;
const TIMER_ELAPSED: usize = 1;

struct State {
    lang: Lang,
    window: HWND,
    /// Which of the three hotkeys are registered.
    hotkeys_ok: [bool; 3],
    banner: Banner,
    icon: HICON,
    taskbar_created: u32,
    settings: Settings,
    recorder: recorder_state::State,
    next_session: u32,
    recording: Option<Active>,
    config_file: Option<String>,
}

struct Active {
    session: u32,
    recording: Recording,
    /// For the elapsed time in the tray tip.
    since: Instant,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn state<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with_borrow_mut(|s| s.as_mut().map(f))
}

pub fn run(config_file: Option<&str>) -> i32 {
    let Some(_guard) = single_instance::acquire() else {
        return exit::OK;
    };
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            lpszClassName: single_instance::WINDOW_CLASS,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return exit::FAILURE;
        }
        let loaded = config::load(config_file);
        let mut settings = loaded.settings;
        if loaded.missing {
            if let Some(dir) = output::default_dir() {
                settings.dir = dir.display().to_string();
            }
            config::save(config_file, &settings);
        }
        STATE.set(Some(State {
            lang: settings
                .lang
                .unwrap_or_else(|| Lang::from_langid(GetUserDefaultUILanguage())),
            window: HWND::default(),
            hotkeys_ok: [false; 3],
            banner: if loaded.newer_version {
                Banner::Newer
            } else {
                Banner::None
            },
            icon: icon::tray_icon(false).unwrap_or_default(),
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
            settings,
            recorder: recorder_state::State::Idle,
            next_session: 1,
            recording: None,
            config_file: config_file.map(str::to_string),
        }));
        // A hidden top-level window rather than a message-only one: the tray menu needs a foreground window.
        let Ok(window) = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            single_instance::WINDOW_CLASS,
            w!("Recwren"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance.into()),
            None,
        ) else {
            return exit::FAILURE;
        };
        add_tray_icon(window);
        state(|s| s.window = window);
        register_hotkeys(window);
        if loaded.missing {
            show_settings(window);
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            if settings_window::translate(&message) {
                continue;
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    exit::OK
}

fn clock(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

fn notify_data(window: HWND) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: window,
        uID: TRAY_ID,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
        uCallbackMessage: WM_TRAY,
        hIcon: state(|s| s.icon).unwrap_or_default(),
        ..Default::default()
    };
    let tip = state(|s| match &s.recording {
        Some(Active { since, .. }) => {
            let recording = s.lang.pick("录制中", "Recording");
            format!("Recwren · {recording} {}", clock(since.elapsed().as_secs()))
        }
        None => "Recwren".to_string(),
    })
    .unwrap_or_default();
    for (dst, src) in data.szTip.iter_mut().take(127).zip(tip.encode_utf16()) {
        *dst = src;
    }
    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    data
}

unsafe fn add_tray_icon(window: HWND) {
    let data = notify_data(window);
    unsafe {
        let _ = Shell_NotifyIconW(NIM_ADD, &data);
        let _ = Shell_NotifyIconW(NIM_SETVERSION, &data);
    }
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match message {
            WM_TRAY => {
                match lparam.0 as u32 & 0xffff {
                    WM_CONTEXTMENU => show_menu(window),
                    WM_LBUTTONDBLCLK => show_settings(window),
                    _ => {}
                }
                LRESULT(0)
            }
            single_instance::WM_SHOW_SETTINGS => {
                show_settings(window);
                LRESULT(0)
            }
            WM_HOTKEY => {
                on_hotkey(window, wparam.0, Instant::now());
                LRESULT(0)
            }
            WM_TIMER if wparam.0 == TIMER_ELAPSED => {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &notify_data(window));
                LRESULT(0)
            }
            WM_RECORDING_ENDED => {
                on_recording_ended(window, wparam.0 as u32);
                LRESULT(0)
            }
            WM_CLOSE => {
                apply(window, Command::Quit, Instant::now(), None);
                LRESULT(0)
            }
            // Sign-out, restart or shutdown: save the recording before the process is ended.
            WM_ENDSESSION if wparam.0 != 0 => {
                apply(window, Command::Quit, Instant::now(), None);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            WM_DISPLAYCHANGE | WM_DPICHANGED => {
                set_icon(window, state(|s| s.recording.is_some()).unwrap_or_default());
                LRESULT(0)
            }
            m if Some(m) == state(|s| s.taskbar_created) => {
                set_icon(window, state(|s| s.recording.is_some()).unwrap_or_default());
                add_tray_icon(window);
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}

unsafe fn show_menu(window: HWND) {
    let Some((lang, taskbar)) = state(|s| (s.lang, s.settings.desktop_taskbar)) else {
        return;
    };
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return;
        };
        let item = |id: usize, flags: MENU_ITEM_FLAGS, zh, en| {
            let _ = AppendMenuW(menu, MF_STRING | flags, id, &HSTRING::from(lang.pick(zh, en)));
        };
        let checked = if taskbar { MF_CHECKED } else { MF_UNCHECKED };
        item(
            IDM_TASKBAR,
            checked,
            "桌面录制包含任务栏",
            "Include taskbar in desktop recordings",
        );
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        item(IDM_OPEN_FOLDER, MF_ENABLED, "打开视频文件夹", "Open video folder");
        item(IDM_SETTINGS, MF_ENABLED, "设置", "Settings");
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
        item(IDM_EXIT, MF_ENABLED, "退出", "Exit");
        let _ = SetMenuDefaultItem(menu, IDM_SETTINGS as u32, 0);
        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        let _ = SetForegroundWindow(window);
        let command = TrackPopupMenuEx(
            menu,
            (TPM_RIGHTBUTTON | TPM_RETURNCMD).0,
            point.x,
            point.y,
            window,
            None,
        );
        let _ = PostMessageW(Some(window), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        match command.0 as usize {
            IDM_TASKBAR => {
                update(|s| s.desktop_taskbar = !s.desktop_taskbar);
                settings_window::refresh();
            }
            IDM_OPEN_FOLDER => open_video_folder(),
            IDM_SETTINGS => show_settings(window),
            IDM_EXIT => apply(window, Command::Quit, Instant::now(), None),
            _ => {}
        }
    }
}

fn open_video_folder() {
    let Some(folder) = state(|s| output::dir(&s.settings)).flatten() else {
        return;
    };
    if std::fs::create_dir_all(&folder).is_err() {
        return;
    }
    unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            &HSTRING::from(folder.as_os_str()),
            None,
            None,
            SW_SHOWNORMAL,
        );
    }
}

unsafe fn show_settings(_window: HWND) {
    // Saving tells whether the INI can be written; the first run also creates it.
    save();
    settings_window::open();
}

/// Writes the INI and returns why it could not be written.
fn save() -> Banner {
    let Some((config_file, settings, banner)) = state(|s| (s.config_file.clone(), s.settings.clone(), s.banner)) else {
        return Banner::None;
    };
    if banner == Banner::Newer {
        return banner;
    }
    let banner = if config::save(config_file.as_deref(), &settings) {
        Banner::None
    } else {
        Banner::ReadOnly
    };
    state(|s| s.banner = banner);
    banner
}

pub fn settings() -> Settings {
    state(|s| s.settings.clone()).unwrap_or_default()
}

pub fn lang() -> Lang {
    state(|s| s.lang).unwrap_or(Lang::En)
}

pub fn banner() -> Banner {
    state(|s| s.banner).unwrap_or(Banner::None)
}

/// Changes the settings for the next recording and saves them.
pub fn update(f: impl FnOnce(&mut Settings)) -> Banner {
    adjust(f);
    save()
}

/// Changes the settings for the next recording without saving them.
pub fn adjust(f: impl FnOnce(&mut Settings)) {
    state(|s| f(&mut s.settings));
}

pub fn hotkeys_ok() -> [bool; 3] {
    state(|s| s.hotkeys_ok).unwrap_or_default()
}

/// While a hotkey box has focus, the keys must reach it instead of starting a recording.
pub fn pause_hotkeys(paused: bool) {
    let Some(window) = state(|s| s.window) else { return };
    if paused {
        for i in 0..Action::ALL.len() {
            hotkey::unregister(Some(window), i as i32 + 1);
        }
    } else {
        register_hotkeys(window);
    }
}

fn register_hotkeys(window: HWND) {
    let Some(hotkeys) = state(|s| s.settings.hotkeys) else {
        return;
    };
    let mut ok = [false; 3];
    for (i, hotkey) in hotkeys.iter().enumerate() {
        hotkey::unregister(Some(window), i as i32 + 1);
        ok[i] = hotkey::register(Some(window), i as i32 + 1, *hotkey);
    }
    state(|s| s.hotkeys_ok = ok);
}

/// Whether no other program holds `hotkey`; Recwren's own hotkeys must be paused first.
pub fn hotkey_free(hotkey: Hotkey) -> bool {
    const PROBE: i32 = 100;
    let free = hotkey::register(None, PROBE, hotkey);
    if free {
        hotkey::unregister(None, PROBE);
    }
    free
}

unsafe fn on_hotkey(window: HWND, id: usize, at: Instant) {
    let Some(&action) = Action::ALL.get(id.wrapping_sub(1)) else {
        return;
    };
    let mode = match action {
        Action::Desktop => Mode::Desktop,
        Action::Window => Mode::Window,
        Action::Region => Mode::Region,
    };
    if region_picker::is_open() {
        return;
    }
    let idle = state(|s| s.recorder == recorder_state::State::Idle).unwrap_or(false);
    if mode == Mode::Region && idle {
        // The picker runs its own message loop, so the state must not stay borrowed meanwhile.
        let Some((mut settings, config_file, lang)) = state(|s| (s.settings.clone(), s.config_file.clone(), s.lang))
        else {
            return;
        };
        let Some(area) = pick_region(&mut settings, config_file.as_deref(), lang) else {
            return;
        };
        state(|s| s.settings.last_region = settings.last_region);
        unsafe { apply(window, Command::Toggle(mode), Instant::now(), Some(area)) };
        return;
    }
    unsafe { apply(window, Command::Toggle(mode), at, None) };
}

/// `region` is the area picked for a region recording.
unsafe fn apply(window: HWND, command: Command, at: Instant, region: Option<Rect>) {
    let Some(effect) = state(|s| {
        let (next, effect) = recorder_state::step(s.recorder, command, s.next_session);
        s.recorder = next;
        if matches!(effect, Effect::Start { .. }) {
            s.next_session += 1;
        }
        effect
    }) else {
        return;
    };
    unsafe {
        match effect {
            Effect::None => {}
            Effect::Start { session, mode } => start_recording(window, session, mode, at, region),
            Effect::Stop { exit, .. } => {
                if let Some(active) = state(|s| s.recording.take()).flatten() {
                    finished(window, active.recording.stop());
                }
                if exit {
                    quit(window);
                }
            }
            Effect::Exit => quit(window),
        }
    }
}

unsafe fn start_recording(window: HWND, session: u32, mode: Mode, at: Instant, region: Option<Rect>) {
    let Some(request) = state(|s| request_for(mode, &s.settings, s.settings.desktop_taskbar, s.lang, at, region))
    else {
        return;
    };
    let request = match request {
        Ok(request) => request,
        Err(e) => {
            unsafe {
                finished(
                    window,
                    Outcome {
                        end: End::Failed,
                        error: Some(e),
                        ..Default::default()
                    },
                );
                apply(window, Command::Ended { session }, at, None);
            }
            return;
        }
    };
    let raw = window.0 as isize;
    let recording = recorder::start(request, move || unsafe {
        let window = HWND(raw as *mut core::ffi::c_void);
        let _ = PostMessageW(Some(window), WM_RECORDING_ENDED, WPARAM(session as usize), LPARAM(0));
    });
    state(|s| {
        s.recording = Some(Active {
            session,
            recording,
            since: Instant::now(),
        })
    });
    unsafe {
        toast::close();
        set_icon(window, true);
        SetTimer(Some(window), TIMER_ELAPSED, 1000, None);
    }
}

unsafe fn on_recording_ended(window: HWND, session: u32) {
    // The recording ended by itself (error, low disk) rather than by the hotkey.
    let ended = state(|s| match &s.recording {
        Some(active) if active.session == session => s.recording.take(),
        _ => None,
    })
    .flatten();
    unsafe {
        if let Some(active) = ended {
            finished(window, active.recording.wait());
        }
        apply(window, Command::Ended { session }, Instant::now(), None);
    }
}

unsafe fn finished(window: HWND, outcome: Outcome) {
    let lang = lang();
    unsafe {
        let _ = KillTimer(Some(window), TIMER_ELAPSED);
        set_icon(window, false);
    }
    let saved = outcome.file.as_ref().map(|file| {
        let name = file.file_name().map(|n| n.to_string_lossy()).unwrap_or_default();
        let hint = lang.pick("点击在文件夹中显示", "Click to show it in its folder");
        format!("{name} · {}\n{hint}", clock(outcome.duration_ms / 1000))
    });
    match (&outcome.error, outcome.end, saved) {
        (Some(e), _, saved) => {
            let reason = outcome.problem.map_or(e.as_str(), |p| problem_text(lang, p));
            match saved {
                Some(saved) => toast::show(
                    lang.pick(
                        "录制出错，已保存录到的部分",
                        "Recording failed; what was recorded is saved",
                    ),
                    &format!("{reason}\n{saved}"),
                    outcome.file,
                    6000,
                ),
                None => toast::show(lang.pick("录制失败", "Recording failed"), reason, None, 6000),
            }
        }
        (None, End::DiskLow, saved) => toast::show(
            lang.pick(
                "磁盘空间不足，录制已停止并保存",
                "Disk space is low; the recording was stopped and saved",
            ),
            &saved.unwrap_or_default(),
            outcome.file,
            6000,
        ),
        (None, _, Some(saved)) => toast::show(lang.pick("已保存", "Saved"), &saved, outcome.file, 3000),
        (None, _, None) => {}
    }
}

fn problem_text(lang: Lang, problem: Problem) -> &'static str {
    match problem {
        Problem::Busy => lang.pick("已有一个录制在进行", "Another recording is in progress"),
        Problem::FolderUnwritable => lang.pick(
            "无法在保存位置创建视频，请在设置中检查保存位置",
            "Cannot create the video in the save folder; check it in Settings",
        ),
        Problem::DiskFull => lang.pick(
            "保存位置所在磁盘剩余空间不足 1 GB",
            "Less than 1 GB is free on the drive of the save folder",
        ),
        Problem::WindowGone => lang.pick("窗口已最小化或关闭", "The window is minimized or closed"),
        Problem::TooShort => lang.pick("录制时间太短，没有保存视频", "The recording was too short to save"),
    }
}

unsafe fn set_icon(window: HWND, recording: bool) {
    let Some(new) = icon::tray_icon(recording) else { return };
    if let Some(old) = state(|s| std::mem::replace(&mut s.icon, new)) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &notify_data(window));
            let _ = DestroyIcon(old);
        }
    }
}

unsafe fn quit(window: HWND) {
    unsafe {
        settings_window::close();
        let _ = Shell_NotifyIconW(NIM_DELETE, &notify_data(window));
        for i in 0..Action::ALL.len() {
            hotkey::unregister(Some(window), i as i32 + 1);
        }
        if let Some(icon) = state(|s| s.icon) {
            let _ = DestroyIcon(icon);
        }
        let _ = DestroyWindow(window);
    }
}
