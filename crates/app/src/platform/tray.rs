use std::cell::RefCell;
use std::path::PathBuf;

use recwren_core::cli::exit;
use recwren_core::hotkey::Action;
use recwren_core::lang::Lang;
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Globalization::GetUserDefaultUILanguage;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    FOLDERID_Videos, KF_FLAG_DEFAULT, NIF_ICON, NIF_MESSAGE, NIF_SHOWTIP, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_SETVERSION,
    NOTIFYICON_VERSION_4, NOTIFYICONDATAW, SHGetKnownFolderPath, Shell_NotifyIconW, ShellExecuteW,
};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use super::{hotkey, icon, single_instance};

const WM_TRAY: u32 = WM_APP + 2;
const TRAY_ID: u32 = 1;
const IDM_TASKBAR: usize = 1;
const IDM_OPEN_FOLDER: usize = 2;
const IDM_SETTINGS: usize = 3;
const IDM_EXIT: usize = 4;

struct State {
    lang: Lang,
    include_taskbar: bool,
    icon: HICON,
    taskbar_created: u32,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn state<T>(f: impl FnOnce(&mut State) -> T) -> Option<T> {
    STATE.with_borrow_mut(|s| s.as_mut().map(f))
}

pub fn run() -> i32 {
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
        STATE.set(Some(State {
            lang: Lang::from_langid(GetUserDefaultUILanguage()),
            include_taskbar: false,
            icon: icon::tray_icon(false).unwrap_or_default(),
            taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")),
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
        for (i, action) in Action::ALL.iter().enumerate() {
            hotkey::register(Some(window), i as i32 + 1, action.default_hotkey());
        }
        let mut message = MSG::default();
        while GetMessageW(&mut message, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    exit::OK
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
    for (dst, src) in data.szTip.iter_mut().zip("Recwren".encode_utf16()) {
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
            // Recording is started from here once the capture pipeline exists (M2).
            WM_HOTKEY => LRESULT(0),
            WM_CLOSE => {
                quit(window);
                LRESULT(0)
            }
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            m if Some(m) == state(|s| s.taskbar_created) => {
                add_tray_icon(window);
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}

unsafe fn show_menu(window: HWND) {
    let Some((lang, taskbar)) = state(|s| (s.lang, s.include_taskbar)) else {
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
                state(|s| s.include_taskbar = !s.include_taskbar);
            }
            IDM_OPEN_FOLDER => open_video_folder(),
            IDM_SETTINGS => show_settings(window),
            IDM_EXIT => quit(window),
            _ => {}
        }
    }
}

fn video_folder() -> Option<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const _));
        Some(PathBuf::from(text?).join("Recwren"))
    }
}

fn open_video_folder() {
    let Some(folder) = video_folder() else { return };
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

unsafe fn show_settings(window: HWND) {
    let lang = state(|s| s.lang).unwrap_or(Lang::En);
    let text = lang.pick(
        "设置窗口将在后续阶段实现。",
        "The settings window is not implemented yet.",
    );
    unsafe {
        MessageBoxW(
            Some(window),
            &HSTRING::from(text),
            w!("Recwren"),
            MB_OK | MB_ICONINFORMATION,
        );
    }
}

unsafe fn quit(window: HWND) {
    unsafe {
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
