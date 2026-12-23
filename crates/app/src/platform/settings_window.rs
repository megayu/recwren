//! The settings window: three tabs of native controls (comctl32 v6). Every change is saved at once and
//! applies from the next recording. All of it runs on the tray thread.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::time::Instant;

use recwren_core::encode_params::Quality;
use recwren_core::geometry::Size;
use recwren_core::hotkey::{ALT, Action, CTRL, Hotkey, SHIFT, WIN};
use recwren_core::keycaps::{Input, Keycaps};
use recwren_core::lang::Lang;
use recwren_core::overlay_layout::cap_height;
use recwren_core::settings::{Anchor, KeySize, LINGER_RANGE, MARGIN_RANGE, MAX_RANGE, OPACITY_RANGE, Settings, Theme};
use recwren_core::update;
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Direct2D::Common::{D2D_RECT_F, D2D_SIZE_U};
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::{
    DWRITE_FACTORY_TYPE_SHARED, DWriteCreateFactory, IDWriteFactory, IDWriteTextFormat,
};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Networking::WinHttp::*;
use windows::Win32::System::Com::{
    CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx, CoTaskMemFree,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::Dialogs::{CC_FULLOPEN, CC_RGBINIT, CHOOSECOLORW, ChooseColorW};
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow, SystemParametersInfoForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{HSTRING, PCWSTR, w};

use super::input::Button;
use super::overlay::{self, Keys};
use super::{output, overlay_options, tray};

/// Why the settings cannot be saved, shown in a bar above the tabs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Banner {
    None,
    ReadOnly,
    Newer,
}

const CLASS: PCWSTR = w!("RecwrenSettings");
const PREVIEW_CLASS: PCWSTR = w!("RecwrenPreview");
const WM_UPDATE_RESULT: u32 = WM_APP + 20;
const TIMER_PREVIEW: usize = 1;

/// Client width and layout in DIPs.
const WIDTH: i32 = 484;
const BANNER: i32 = 34;
const TAB_HEIGHT: i32 = 584;

const ID_TAB: i32 = 100;
const ID_BANNER: i32 = 101;
const ID_HOTKEY: i32 = 110;
const ID_CONFLICT: i32 = 113;
const ID_RESET: i32 = 116;
const ID_TASKBAR: i32 = 117;
const ID_SYSTEM_AUDIO: i32 = 118;
const ID_MICROPHONE: i32 = 119;
const ID_PREVIEW: i32 = 130;
const ID_KEYS: i32 = 131;
const ID_ANCHOR: i32 = 132;
const ID_MARGIN: i32 = 141;
const ID_MARGIN_VALUE: i32 = 142;
const ID_SIZE: i32 = 143;
const ID_THEME: i32 = 146;
const ID_BG: i32 = 147;
const ID_FG: i32 = 148;
const ID_BG_SWATCH: i32 = 149;
const ID_FG_SWATCH: i32 = 150;
const ID_OPACITY_LABEL: i32 = 151;
const ID_OPACITY: i32 = 152;
const ID_OPACITY_VALUE: i32 = 153;
const ID_MAX: i32 = 154;
const ID_MAX_UPDOWN: i32 = 155;
const ID_LINGER: i32 = 156;
const ID_LINGER_VALUE: i32 = 157;
const ID_CLICKS: i32 = 158;
const ID_QUALITY: i32 = 170;
const ID_SIZE_ESTIMATE: i32 = 173;
const ID_FPS30: i32 = 176;
const ID_FPS60: i32 = 177;
const ID_DIR: i32 = 178;
const ID_CHANGE_DIR: i32 = 179;
const ID_OPEN_DIR: i32 = 180;
const ID_UPDATE: i32 = 190;
const ID_UPDATE_STATUS: i32 = 191;
/// Gray hint labels take ids from here up.
const ID_HINT: i32 = 300;
/// Labels of the key options, disabled with them.
const ID_KEY_LABEL: i32 = 400;

const QUALITIES: [Quality; 3] = [Quality::Clear, Quality::Balanced, Quality::Small];
const SIZES: [KeySize; 3] = [KeySize::Small, KeySize::Medium, KeySize::Large];
const THEMES: [Theme; 4] = [Theme::Dark, Theme::Light, Theme::Yellow, Theme::Custom];

const SS_RIGHT: u32 = 0x2;
const SS_NOPREFIX: u32 = 0x80;
const SS_CENTERIMAGE: u32 = 0x200;
const TBM_GETPOS: u32 = WM_USER;

const GRAY_TEXT: COLORREF = COLORREF(0x006d_6d6d);
const RED_TEXT: COLORREF = COLORREF(0x001c_2bc4);
const BANNER_BACK: COLORREF = COLORREF(0x00e9_e7fd);
const BANNER_TEXT: COLORREF = COLORREF(0x0010_1a8a);

/// A child control; `rect` is x, y, width, height in DIPs below the banner. `page` is None outside the tabs.
struct Spec {
    id: i32,
    class: PCWSTR,
    text: String,
    style: u32,
    page: Option<usize>,
    rect: [i32; 4],
}

struct Builder {
    specs: Vec<Spec>,
    page: Option<usize>,
    hints: i32,
    key_labels: i32,
}

impl Builder {
    fn add(&mut self, id: i32, class: PCWSTR, text: &str, style: u32, rect: [i32; 4]) {
        self.specs.push(Spec {
            id,
            class,
            text: text.to_string(),
            style,
            page: self.page,
            rect,
        });
    }

    fn label(&mut self, text: &str, rect: [i32; 4]) {
        self.add(0, w!("STATIC"), text, SS_NOPREFIX, rect);
    }

    fn key_label(&mut self, text: &str, rect: [i32; 4]) {
        self.key_labels += 1;
        self.add(ID_KEY_LABEL + self.key_labels, w!("STATIC"), text, SS_NOPREFIX, rect);
    }

    fn hint(&mut self, text: &str, rect: [i32; 4]) {
        self.hints += 1;
        self.add(ID_HINT + self.hints, w!("STATIC"), text, SS_NOPREFIX, rect);
    }

    fn group(&mut self, text: &str, rect: [i32; 4]) {
        self.add(0, w!("BUTTON"), text, BS_GROUPBOX as u32, rect);
    }

    fn check(&mut self, id: i32, text: &str, rect: [i32; 4]) {
        self.add(
            id,
            w!("BUTTON"),
            text,
            BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0 | WS_GROUP.0,
            rect,
        );
    }

    fn radio(&mut self, id: i32, text: &str, first: bool, rect: [i32; 4]) {
        let group = if first { WS_TABSTOP.0 | WS_GROUP.0 } else { 0 };
        self.add(id, w!("BUTTON"), text, BS_AUTORADIOBUTTON as u32 | group, rect);
    }

    fn button(&mut self, id: i32, text: &str, rect: [i32; 4]) {
        self.add(
            id,
            w!("BUTTON"),
            text,
            BS_PUSHBUTTON as u32 | WS_TABSTOP.0 | WS_GROUP.0,
            rect,
        );
    }

    fn value(&mut self, id: i32, rect: [i32; 4]) {
        self.add(id, w!("STATIC"), "", SS_NOPREFIX, rect);
    }

    fn trackbar(&mut self, id: i32, rect: [i32; 4]) {
        self.add(
            id,
            TRACKBAR_CLASSW,
            "",
            TBS_HORZ | TBS_NOTICKS | WS_TABSTOP.0 | WS_GROUP.0,
            rect,
        );
    }
}

/// Every control in creation order, which is also the tab order.
fn build(lang: Lang) -> Vec<Spec> {
    let t = |zh, en| lang.pick(zh, en);
    let mut b = Builder {
        specs: Vec::new(),
        page: None,
        hints: 0,
        key_labels: 0,
    };
    b.add(
        ID_BANNER,
        w!("STATIC"),
        "",
        SS_NOPREFIX | SS_CENTERIMAGE,
        [8, 8 - BANNER, 468, 26],
    );
    b.add(
        ID_TAB,
        WC_TABCONTROLW,
        "",
        WS_TABSTOP.0 | WS_GROUP.0,
        [8, 0, 468, TAB_HEIGHT],
    );
    let p = 40;

    b.page = Some(0);
    b.group(
        t("快捷键（再按一次同一个键停止）", "Hotkeys (press again to stop)"),
        [20, p, 444, 190],
    );
    let rows = [
        (
            t("录制桌面：", "Screen:"),
            t("鼠标所在的显示器", "Monitor under the mouse"),
        ),
        (
            t("录制窗口：", "Window:"),
            t("当前正在使用的窗口", "The window you are using"),
        ),
        (t("录制区域：", "Region:"), t("框选一块区域", "Select an area")),
    ];
    for (i, (label, hint)) in rows.iter().enumerate() {
        let y = p + 22 + i as i32 * 44;
        let id = ID_HOTKEY + i as i32;
        b.label(label, [32, y + 4, 78, 18]);
        b.add(
            id,
            w!("EDIT"),
            "",
            ES_AUTOHSCROLL as u32 | WS_BORDER.0 | WS_TABSTOP.0 | WS_GROUP.0,
            [112, y, 150, 23],
        );
        b.hint(hint, [272, y + 4, 184, 18]);
        b.add(
            ID_CONFLICT + i as i32,
            w!("STATIC"),
            "",
            SS_NOPREFIX,
            [112, y + 25, 344, 16],
        );
    }
    b.button(ID_RESET, t("恢复默认", "Defaults"), [32, p + 154, 90, 25]);
    let y = p + 200;
    b.group(t("桌面", "Screen"), [20, y, 444, 84]);
    b.check(ID_TASKBAR, t("包含任务栏", "Include taskbar"), [32, y + 22, 300, 20]);
    b.hint(
        t(
            "任务栏可能显示通知和聊天内容。托盘菜单里也可以切换。",
            "The taskbar may reveal notifications and chats. Also in the tray menu.",
        ),
        [50, y + 44, 404, 32],
    );
    let y = y + 94;
    b.group(t("声音", "Audio"), [20, y, 444, 72]);
    b.check(ID_SYSTEM_AUDIO, t("系统声音", "System audio"), [32, y + 22, 150, 20]);
    b.check(ID_MICROPHONE, t("麦克风", "Microphone"), [190, y + 22, 150, 20]);
    b.hint(
        t(
            "默认关闭。两项都勾选时混在一起。",
            "Off by default. Both checked are mixed.",
        ),
        [32, y + 46, 420, 18],
    );

    b.page = Some(1);
    b.add(ID_PREVIEW, PREVIEW_CLASS, "", WS_BORDER.0, [20, p, 444, 150]);
    b.hint(
        t(
            "预览：只出现在视频里，录制时屏幕上看不到",
            "Preview: in the video only, not shown on screen while recording",
        ),
        [20, p + 154, 444, 18],
    );
    let q = p + 180;
    b.group("", [20, q, 444, 296]);
    b.check(ID_KEYS, t("显示按键", "Show keys"), [30, q - 2, 110, 20]);
    b.key_label(t("位置：", "Position:"), [32, q + 26, 72, 18]);
    for i in 0..9 {
        let (col, row) = (i % 3, i / 3);
        b.radio(ID_ANCHOR + i, "", i == 0, [106 + col * 20, q + 22 + row * 20, 17, 17]);
    }
    b.hint(
        t(
            "相对视频画面；窗口模式下在窗口内",
            "Relative to the video; inside the window in window mode",
        ),
        [176, q + 26, 280, 34],
    );
    b.key_label(t("离边缘：", "Margin:"), [32, q + 94, 72, 18]);
    b.trackbar(ID_MARGIN, [100, q + 90, 200, 26]);
    b.value(ID_MARGIN_VALUE, [304, q + 94, 60, 18]);
    b.key_label(t("大小：", "Size:"), [32, q + 124, 72, 18]);
    for (i, text) in [t("小", "Small"), t("中", "Medium"), t("大", "Large")]
        .iter()
        .enumerate()
    {
        b.radio(ID_SIZE + i as i32, text, i == 0, [106 + i as i32 * 72, q + 122, 70, 20]);
    }
    b.key_label(t("颜色：", "Colors:"), [32, q + 152, 72, 18]);
    b.add(
        ID_THEME,
        w!("COMBOBOX"),
        "",
        CBS_DROPDOWNLIST as u32 | WS_VSCROLL.0 | WS_TABSTOP.0 | WS_GROUP.0,
        [106, q + 148, 130, 200],
    );
    b.button(ID_BG, t("背景色…", "Background…"), [106, q + 178, 96, 25]);
    b.add(ID_BG_SWATCH, w!("STATIC"), "", WS_BORDER.0, [206, q + 182, 17, 17]);
    b.button(ID_FG, t("文字色…", "Text…"), [236, q + 178, 96, 25]);
    b.add(ID_FG_SWATCH, w!("STATIC"), "", WS_BORDER.0, [336, q + 182, 17, 17]);
    b.add(
        ID_OPACITY_LABEL,
        w!("STATIC"),
        t("不透明度：", "Opacity:"),
        SS_NOPREFIX,
        [106, q + 212, 72, 18],
    );
    b.trackbar(ID_OPACITY, [176, q + 208, 160, 26]);
    b.value(ID_OPACITY_VALUE, [340, q + 212, 60, 18]);
    b.key_label(t("最多显示：", "Max shown:"), [32, q + 242, 72, 18]);
    b.add(
        ID_MAX,
        w!("EDIT"),
        "",
        ES_NUMBER as u32 | ES_RIGHT as u32 | WS_BORDER.0 | WS_TABSTOP.0 | WS_GROUP.0,
        [106, q + 238, 44, 23],
    );
    b.add(
        ID_MAX_UPDOWN,
        UPDOWN_CLASSW,
        "",
        UDS_SETBUDDYINT | UDS_ALIGNRIGHT | UDS_ARROWKEYS,
        [150, q + 238, 16, 23],
    );
    b.hint(
        t("超出时最早的按键消失", "Oldest key drops out"),
        [176, q + 242, 280, 18],
    );
    b.key_label(t("停留时间：", "Display time:"), [32, q + 270, 72, 18]);
    b.trackbar(ID_LINGER, [100, q + 266, 200, 26]);
    b.value(ID_LINGER_VALUE, [304, q + 270, 60, 18]);
    let m = q + 306;
    b.group(t("鼠标", "Mouse"), [20, m, 444, 52]);
    b.check(ID_CLICKS, t("显示点击", "Show clicks"), [32, m + 22, 120, 20]);
    b.hint(
        t(
            "细圆圈，左键蓝色、右键橙色、中键绿色",
            "Blue left, orange right, green middle",
        ),
        [160, m + 24, 296, 18],
    );

    b.page = Some(2);
    b.group(t("文件大小", "File size"), [20, p, 444, 150]);
    let qualities = [
        (
            t("清晰", "Sharp"),
            t("原始分辨率，文字最清楚", "Original resolution, crispest text"),
        ),
        (
            t("均衡（推荐）", "Balanced (recommended)"),
            t(
                "原始分辨率，看起来几乎一样",
                "Original resolution, looks nearly the same",
            ),
        ),
        (
            t("小体积", "Small"),
            t("最大缩到 1080p，方便分享", "Scaled to at most 1080p, easy to share"),
        ),
    ];
    for (i, (name, hint)) in qualities.iter().enumerate() {
        let y = p + 22 + i as i32 * 40;
        b.radio(ID_QUALITY + i as i32, name, i == 0, [32, y, 220, 20]);
        b.add(
            ID_SIZE_ESTIMATE + i as i32,
            w!("STATIC"),
            "",
            SS_NOPREFIX | SS_RIGHT,
            [300, y + 2, 152, 18],
        );
        b.hint(hint, [50, y + 20, 400, 18]);
    }
    let y = p + 160;
    b.group(t("帧率", "Frame rate"), [20, y, 444, 72]);
    b.radio(ID_FPS30, "30 fps", true, [32, y + 22, 90, 20]);
    b.radio(ID_FPS60, "60 fps", false, [130, y + 22, 90, 20]);
    b.hint(
        t(
            "画面变化快时用 60，文件更大",
            "Use 60 for fast-changing content; larger files",
        ),
        [32, y + 46, 420, 18],
    );
    let y = y + 82;
    b.group(t("保存位置", "Save location"), [20, y, 444, 136]);
    b.add(
        ID_DIR,
        w!("EDIT"),
        "",
        ES_READONLY as u32 | ES_AUTOHSCROLL as u32 | WS_BORDER.0 | WS_TABSTOP.0 | WS_GROUP.0,
        [32, y + 22, 420, 23],
    );
    b.button(ID_CHANGE_DIR, t("更改…", "Change…"), [32, y + 52, 96, 25]);
    b.button(ID_OPEN_DIR, t("打开文件夹", "Open folder"), [134, y + 52, 110, 25]);
    b.hint(
        t(
            "文件名示例：2026-12-22_11-16-05_chrome.mp4、2026-12-22_11-20-41_桌面.mp4",
            "File name example: 2026-12-22_11-16-05_chrome.mp4, 2026-12-22_11-20-41_desktop.mp4",
        ),
        [32, y + 86, 420, 40],
    );
    b.hint(
        t(
            "修改即时生效；录制中修改的设置从下一次录制开始生效。",
            "Changes apply immediately; during recording they apply to the next recording.",
        ),
        [20, y + 146, 444, 34],
    );

    b.page = None;
    let f = TAB_HEIGHT + 10;
    b.label(&format!("Recwren {}", env!("CARGO_PKG_VERSION")), [12, f + 4, 120, 18]);
    b.add(ID_UPDATE_STATUS, WC_LINK, "", 0, [136, f + 4, 226, 18]);
    b.button(ID_UPDATE, t("检查更新", "Check for updates"), [366, f, 110, 25]);
    b.specs
}

/// Client height below the banner in DIPs.
const BODY_HEIGHT: i32 = TAB_HEIGHT + 10 + 25 + 10;

struct Ui {
    lang: Lang,
    dpi: u32,
    banner: Banner,
    page: usize,
    specs: Vec<Spec>,
    controls: Vec<HWND>,
    font: HFONT,
    banner_brush: HBRUSH,
    bg_brush: HBRUSH,
    fg_brush: HBRUSH,
    /// The tab page's background, which is not a system colour on Windows 11.
    pane: (COLORREF, HBRUSH),
    /// Why each hotkey is shown in red, if it is.
    conflicts: [Option<String>; 3],
    update_request: usize,
    update_url: Option<String>,
    preview: Option<Preview>,
}

thread_local! {
    static WINDOW: Cell<Option<HWND>> = const { Cell::new(None) };
    static UI: RefCell<Option<Ui>> = const { RefCell::new(None) };
    /// Set while controls are filled in from the settings, so their notifications are not changes.
    static LOADING: Cell<bool> = const { Cell::new(false) };
    static CUSTOM_COLORS: RefCell<[COLORREF; 16]> = const { RefCell::new([COLORREF(0x00ff_ffff); 16]) };
}

/// Must not be called while a control may send a message back to the window.
fn ui<T>(f: impl FnOnce(&mut Ui) -> T) -> Option<T> {
    UI.with_borrow_mut(|u| u.as_mut().map(f))
}

fn window() -> Option<HWND> {
    WINDOW.get()
}

fn item(id: i32) -> HWND {
    window()
        .and_then(|w| unsafe { GetDlgItem(Some(w), id) }.ok())
        .unwrap_or_default()
}

fn send(control: HWND, message: u32, wparam: usize, lparam: isize) -> isize {
    unsafe { SendMessageW(control, message, Some(WPARAM(wparam)), Some(LPARAM(lparam))) }.0
}

fn set_text(id: i32, text: &str) {
    unsafe {
        let _ = SetWindowTextW(item(id), &HSTRING::from(text));
    }
}

fn checked(id: i32) -> bool {
    send(item(id), BM_GETCHECK, 0, 0) == BST_CHECKED.0 as isize
}

fn set_check(id: i32, on: bool) {
    let state = if on { BST_CHECKED } else { BST_UNCHECKED };
    send(item(id), BM_SETCHECK, state.0 as usize, 0);
}

fn scale(value: i32, dpi: u32) -> i32 {
    value * dpi as i32 / 96
}

/// The hotkey as shown in its box: `Ctrl + Alt + M`.
fn spaced(hotkey: Hotkey) -> String {
    hotkey.to_string().replace('+', " + ")
}

fn bgr(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xff) << 16) | (rgb & 0xff00) | ((rgb >> 16) & 0xff))
}

/// Opens the window, or brings it to the front when it is open.
pub fn open() {
    if let Some(window) = window() {
        refresh();
        unsafe {
            if IsIconic(window).as_bool() {
                let _ = ShowWindow(window, SW_RESTORE);
            }
            let _ = SetForegroundWindow(window);
        }
        return;
    }
    unsafe { create() };
}

pub fn close() {
    if let Some(window) = window() {
        unsafe {
            let _ = DestroyWindow(window);
        }
    }
}

/// Shows the settings again after they changed elsewhere, such as the tray menu.
pub fn refresh() {
    if window().is_none() {
        return;
    }
    let banner = tray::banner();
    let changed = ui(|u| std::mem::replace(&mut u.banner, banner) != banner).unwrap_or(false);
    if changed {
        unsafe { layout() };
    }
    load();
}

/// Keyboard navigation between the controls; true when the message was handled.
pub fn translate(message: &MSG) -> bool {
    match window() {
        Some(window) => unsafe { IsDialogMessageW(window, message) }.as_bool(),
        None => false,
    }
}

const STYLE: WINDOW_STYLE =
    WINDOW_STYLE(WS_OVERLAPPED.0 | WS_CAPTION.0 | WS_SYSMENU.0 | WS_MINIMIZEBOX.0 | WS_CLIPCHILDREN.0);
const EX_STYLE: WINDOW_EX_STYLE = WS_EX_CONTROLPARENT;

unsafe fn create() {
    unsafe {
        let _ = InitCommonControlsEx(&INITCOMMONCONTROLSEX {
            dwSize: size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_TAB_CLASSES | ICC_BAR_CLASSES | ICC_UPDOWN_CLASS | ICC_LINK_CLASS | ICC_STANDARD_CLASSES,
        });
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let cursor = LoadCursorW(None, IDC_ARROW).unwrap_or_default();
        let classes: [(PCWSTR, WNDPROC); 2] = [(CLASS, Some(window_proc)), (PREVIEW_CLASS, Some(preview_proc))];
        for (name, proc) in classes {
            let class = WNDCLASSW {
                lpfnWndProc: proc,
                hInstance: instance.into(),
                hCursor: cursor,
                hbrBackground: GetSysColorBrush(COLOR_BTNFACE),
                lpszClassName: name,
                ..Default::default()
            };
            RegisterClassW(&class);
        }
        let lang = tray::lang();
        let mut point = POINT::default();
        let _ = GetCursorPos(&mut point);
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(monitor, &mut info);
        let work = info.rcWork;
        let title = lang.pick("Recwren 设置", "Recwren Settings");
        let Ok(window) = CreateWindowExW(
            EX_STYLE,
            CLASS,
            &HSTRING::from(title),
            STYLE,
            work.left,
            work.top,
            100,
            100,
            None,
            None,
            Some(instance.into()),
            None,
        ) else {
            return;
        };
        WINDOW.set(Some(window));
        super::icon::set_window_icons(window, true);
        let specs = build(lang);
        let mut controls = Vec::with_capacity(specs.len());
        for spec in &specs {
            // A transparent group box does not clip the tab control, which paints the box's interior.
            let group = spec.class == w!("BUTTON") && spec.style & 0xf == BS_GROUPBOX as u32;
            let control = CreateWindowExW(
                if group { WS_EX_TRANSPARENT } else { WINDOW_EX_STYLE(0) },
                spec.class,
                &HSTRING::from(spec.text.as_str()),
                WS_CHILD | WS_CLIPSIBLINGS | WINDOW_STYLE(spec.style),
                0,
                0,
                0,
                0,
                Some(window),
                Some(HMENU(spec.id as isize as *mut core::ffi::c_void)),
                Some(instance.into()),
                None,
            )
            .unwrap_or_default();
            controls.push(control);
        }
        let in_use = lang.pick("已被其他程序占用，请换一个", "Already in use. Choose another.");
        let conflicts = tray::hotkeys_ok().map(|ok| (!ok).then(|| in_use.to_string()));
        // Group boxes sit below the controls drawn over them, and the tab control below everything.
        let bottom = |control: HWND| {
            let _ = SetWindowPos(
                control,
                Some(HWND_BOTTOM),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            );
        };
        for (spec, control) in specs.iter().zip(&controls) {
            if spec.class == w!("BUTTON") && spec.style & 0xf == BS_GROUPBOX as u32 {
                bottom(*control);
            }
        }
        if let Some(i) = specs.iter().position(|s| s.id == ID_TAB) {
            bottom(controls[i]);
        }
        UI.set(Some(Ui {
            lang,
            dpi: GetDpiForWindow(window),
            banner: tray::banner(),
            page: 0,
            specs,
            controls,
            font: HFONT::default(),
            banner_brush: CreateSolidBrush(BANNER_BACK),
            bg_brush: HBRUSH::default(),
            fg_brush: HBRUSH::default(),
            pane: (COLORREF(0), HBRUSH::default()),
            conflicts,
            update_request: 0,
            update_url: None,
            preview: None,
        }));
        init_controls(lang);
        layout();
        load();
        let mut rect = RECT::default();
        let _ = GetWindowRect(window, &mut rect);
        let (width, height) = (rect.right - rect.left, rect.bottom - rect.top);
        let x = work.left + ((work.right - work.left) - width).max(0) / 2;
        let y = work.top + ((work.bottom - work.top) - height).max(0) / 2;
        let _ = SetWindowPos(window, None, x, y, 0, 0, SWP_NOSIZE | SWP_NOZORDER);
        let _ = ShowWindow(window, SW_SHOW);
        let _ = SetForegroundWindow(window);
    }
}

unsafe fn init_controls(lang: Lang) {
    let t = |zh, en| lang.pick(zh, en);
    unsafe {
        let tab = item(ID_TAB);
        for (i, name) in [
            t("录制", "Recording"),
            t("按键与鼠标", "Keys && Mouse"),
            t("输出", "Output"),
        ]
        .iter()
        .enumerate()
        {
            let mut text: Vec<u16> = name.encode_utf16().chain([0]).collect();
            let tab_item = TCITEMW {
                mask: TCIF_TEXT,
                pszText: windows::core::PWSTR(text.as_mut_ptr()),
                ..Default::default()
            };
            send(tab, TCM_INSERTITEMW, i, &tab_item as *const _ as isize);
        }
        let theme = item(ID_THEME);
        for name in [
            t("深色", "Dark"),
            t("浅色", "Light"),
            t("高亮黄", "Yellow"),
            t("自定义", "Custom"),
        ] {
            let text = HSTRING::from(name);
            send(theme, CB_ADDSTRING, 0, text.as_ptr() as isize);
        }
        let range = |id: i32, (low, high): (u32, u32)| {
            send(item(id), TBM_SETRANGE, 0, ((high << 16) | low) as isize);
            send(item(id), TBM_SETPAGESIZE, 0, 1);
        };
        range(ID_MARGIN, MARGIN_RANGE);
        range(ID_OPACITY, OPACITY_RANGE);
        range(ID_LINGER, (LINGER_RANGE.0 / 500, LINGER_RANGE.1 / 500));
        send(item(ID_OPACITY), TBM_SETPAGESIZE, 0, 10);
        send(
            item(ID_MAX_UPDOWN),
            UDM_SETRANGE32,
            MAX_RANGE.0 as usize,
            MAX_RANGE.1 as isize,
        );
        send(item(ID_MAX), EM_SETLIMITTEXT, 2, 0);
        for i in 0..3 {
            let _ = SetWindowSubclass(item(ID_HOTKEY + i), Some(hotkey_box_proc), 1, i as usize);
        }
    }
}

fn message_font(dpi: u32) -> HFONT {
    let mut metrics = NONCLIENTMETRICSW {
        cbSize: size_of::<NONCLIENTMETRICSW>() as u32,
        ..Default::default()
    };
    unsafe {
        let _ = SystemParametersInfoForDpi(
            SPI_GETNONCLIENTMETRICS.0,
            metrics.cbSize,
            Some(&mut metrics as *mut _ as *mut core::ffi::c_void),
            0,
            dpi,
        );
        CreateFontIndirectW(&metrics.lfMessageFont)
    }
}

/// Positions every control for the window's DPI and the banner, and sizes the window to fit.
unsafe fn layout() {
    let Some(window) = window() else { return };
    let dpi = unsafe { GetDpiForWindow(window) };
    let font = message_font(dpi);
    let Some((rects, controls, banner, old_font)) = ui(|u| {
        u.dpi = dpi;
        (
            u.specs.iter().map(|s| s.rect).collect::<Vec<_>>(),
            u.controls.clone(),
            u.banner,
            std::mem::replace(&mut u.font, font),
        )
    }) else {
        return;
    };
    let top = if banner == Banner::None { 8 } else { 8 + BANNER };
    unsafe {
        for (rect, control) in rects.iter().zip(&controls) {
            let [x, y, w, h] = *rect;
            let _ = SetWindowPos(
                *control,
                None,
                scale(x, dpi),
                scale(y + top, dpi),
                scale(w, dpi),
                scale(h, dpi),
                SWP_NOZORDER | SWP_NOACTIVATE,
            );
            send(*control, WM_SETFONT, font.0 as usize, 0);
        }
        send(item(ID_MAX_UPDOWN), UDM_SETBUDDY, item(ID_MAX).0 as usize, 0);
        update_pane();
        if !old_font.is_invalid() {
            let _ = DeleteObject(old_font.into());
        }
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: scale(WIDTH, dpi),
            bottom: scale(top + BODY_HEIGHT, dpi),
        };
        let _ = AdjustWindowRectExForDpi(&mut rect, STYLE, false, EX_STYLE, dpi);
        let _ = SetWindowPos(
            window,
            None,
            0,
            0,
            rect.right - rect.left,
            rect.bottom - rect.top,
            SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE,
        );
    }
    show_controls();
}

/// Shows the controls of the current tab, the banner and the hotkey conflicts that apply.
fn show_controls() {
    let Some((specs, controls, page, banner, conflicts, lang)) = ui(|u| {
        (
            u.specs.iter().map(|s| (s.id, s.page)).collect::<Vec<_>>(),
            u.controls.clone(),
            u.page,
            u.banner,
            u.conflicts.clone(),
            u.lang,
        )
    }) else {
        return;
    };
    let banner_text = match banner {
        Banner::None => "",
        Banner::ReadOnly => lang.pick(
            "设置无法保存：程序所在文件夹不可写，请把程序移到其他文件夹",
            "Can't save settings: this folder isn't writable. Move Recwren to another folder.",
        ),
        Banner::Newer => lang.pick(
            "设置文件来自更新版本的 Recwren，这里的修改不会保存。",
            "The settings file is from a newer Recwren; changes here are not saved.",
        ),
    };
    set_text(ID_BANNER, banner_text);
    for (i, conflict) in conflicts.iter().enumerate() {
        set_text(ID_CONFLICT + i as i32, conflict.as_deref().unwrap_or(""));
    }
    for ((id, on_page), control) in specs.iter().zip(&controls) {
        let visible = on_page.is_none_or(|p| p == page)
            && match *id {
                ID_BANNER => banner != Banner::None,
                id if (ID_CONFLICT..ID_CONFLICT + 3).contains(&id) => conflicts[(id - ID_CONFLICT) as usize].is_some(),
                _ => true,
            };
        unsafe {
            let _ = ShowWindow(*control, if visible { SW_SHOWNA } else { SW_HIDE });
        }
    }
    if let Some(window) = window() {
        unsafe {
            // Hidden controls leave their pixels on the tab control unless everything is repainted.
            let _ = RedrawWindow(Some(window), None, None, RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN);
            if page == 1 {
                SetTimer(Some(window), TIMER_PREVIEW, 33, None);
            } else {
                let _ = KillTimer(Some(window), TIMER_PREVIEW);
            }
        }
    }
}

/// The key options are disabled, not hidden, while keys are off; the colours only apply to the custom theme.
fn enable_controls(settings: &Settings) {
    let keys = settings.keys_enabled;
    let custom = keys && settings.keys_theme == Theme::Custom;
    let mut ids: Vec<(i32, bool)> = (ID_KEY_LABEL + 1..ID_KEY_LABEL + 7).map(|id| (id, keys)).collect();
    ids.extend((ID_ANCHOR..ID_ANCHOR + 9).map(|id| (id, keys)));
    ids.extend((ID_SIZE..ID_SIZE + 3).map(|id| (id, keys)));
    ids.extend(
        [
            ID_MARGIN,
            ID_MARGIN_VALUE,
            ID_THEME,
            ID_MAX,
            ID_MAX_UPDOWN,
            ID_LINGER,
            ID_LINGER_VALUE,
        ]
        .map(|id| (id, keys)),
    );
    ids.extend(
        [
            ID_BG,
            ID_FG,
            ID_BG_SWATCH,
            ID_FG_SWATCH,
            ID_OPACITY_LABEL,
            ID_OPACITY,
            ID_OPACITY_VALUE,
        ]
        .map(|id| (id, custom)),
    );
    for (id, on) in ids {
        unsafe {
            let _ = EnableWindow(item(id), on);
        }
    }
}

fn seconds(ms: u32, lang: Lang) -> String {
    let value = if ms.is_multiple_of(1000) {
        format!("{}", ms / 1000)
    } else {
        format!("{:.1}", ms as f32 / 1000.0)
    };
    format!("{value}{}", lang.pick(" 秒", " s"))
}

/// Fills every control in from the settings.
fn load() {
    let Some(lang) = ui(|u| u.lang) else { return };
    let s = tray::settings();
    LOADING.set(true);
    let focus = unsafe { GetFocus() };
    for i in 0..3 {
        if focus != item(ID_HOTKEY + i) {
            set_text(ID_HOTKEY + i, &spaced(s.hotkeys[i as usize]));
        }
    }
    set_check(ID_TASKBAR, s.desktop_taskbar);
    set_check(ID_SYSTEM_AUDIO, s.system_audio);
    set_check(ID_MICROPHONE, s.microphone);
    set_check(ID_KEYS, s.keys_enabled);
    set_check(ID_CLICKS, s.click_ripple);
    for (i, anchor) in Anchor::ALL.iter().enumerate() {
        set_check(ID_ANCHOR + i as i32, *anchor == s.keys_anchor);
    }
    for (i, size) in SIZES.iter().enumerate() {
        set_check(ID_SIZE + i as i32, *size == s.keys_size);
    }
    for (i, quality) in QUALITIES.iter().enumerate() {
        set_check(ID_QUALITY + i as i32, *quality == s.quality);
    }
    set_check(ID_FPS30, s.fps != 60);
    set_check(ID_FPS60, s.fps == 60);
    let position = |id: i32, value: u32| send(item(id), TBM_SETPOS, 1, value as isize);
    position(ID_MARGIN, s.keys_margin_pct);
    set_text(ID_MARGIN_VALUE, &format!("{}%", s.keys_margin_pct));
    position(ID_OPACITY, s.keys_opacity);
    set_text(ID_OPACITY_VALUE, &format!("{}%", s.keys_opacity));
    position(ID_LINGER, (s.keys_linger_ms + 250) / 500);
    set_text(ID_LINGER_VALUE, &seconds(s.keys_linger_ms, lang));
    let theme = THEMES.iter().position(|t| *t == s.keys_theme).unwrap_or(0);
    send(item(ID_THEME), CB_SETCURSEL, theme, 0);
    send(
        item(ID_MAX_UPDOWN),
        UDM_SETPOS32,
        0,
        s.keys_max.clamp(MAX_RANGE.0, MAX_RANGE.1) as isize,
    );
    let dir = output::dir(&s).map(|d| d.display().to_string()).unwrap_or_default();
    set_text(ID_DIR, &dir);
    let factor = if s.fps == 60 { 1.6 } else { 1.0 };
    for (i, (low, high)) in [(40.0, 90.0), (20.0, 45.0), (10.0, 20.0)].iter().enumerate() {
        let text = format!(
            "{}{}–{}{}",
            lang.pick("约 ", "≈ "),
            (low * factor) as u32,
            (high * factor) as u32,
            lang.pick(" MB/分钟", " MB/min")
        );
        set_text(ID_SIZE_ESTIMATE + i as i32, &text);
    }
    let brushes = unsafe { (CreateSolidBrush(bgr(s.keys_bg)), CreateSolidBrush(bgr(s.keys_fg))) };
    if let Some((bg, fg)) = ui(|u| {
        let old = (u.bg_brush, u.fg_brush);
        (u.bg_brush, u.fg_brush) = brushes;
        if let Some(preview) = &mut u.preview {
            preview.restart(&s);
        }
        old
    }) {
        unsafe {
            let _ = DeleteObject(bg.into());
            let _ = DeleteObject(fg.into());
            let _ = InvalidateRect(Some(item(ID_BG_SWATCH)), None, true);
            let _ = InvalidateRect(Some(item(ID_FG_SWATCH)), None, true);
        }
    }
    enable_controls(&s);
    LOADING.set(false);
}

/// Saves a change, shows the banner when it cannot be saved, and shows the settings again.
fn change(f: impl FnOnce(&mut Settings)) {
    apply(f, true);
}

fn apply(f: impl FnOnce(&mut Settings), save: bool) {
    if LOADING.get() {
        return;
    }
    if save {
        tray::update(f);
    } else {
        tray::adjust(f);
    }
    refresh();
}

fn on_command(window: HWND, id: i32, code: u32) {
    let clicked = code == BN_CLICKED;
    match id {
        ID_RESET if clicked => {
            change(|s| s.hotkeys = Action::ALL.map(Action::default_hotkey));
            tray::pause_hotkeys(false);
            let in_use = ui(|u| {
                u.lang
                    .pick("已被其他程序占用，请换一个", "Already in use. Choose another.")
            });
            let ok = tray::hotkeys_ok();
            ui(|u| {
                for (conflict, ok) in u.conflicts.iter_mut().zip(ok) {
                    *conflict = (!ok).then(|| in_use.unwrap_or_default().to_string());
                }
            });
            show_controls();
        }
        ID_TASKBAR if clicked => change(|s| s.desktop_taskbar = checked(ID_TASKBAR)),
        ID_SYSTEM_AUDIO if clicked => change(|s| s.system_audio = checked(ID_SYSTEM_AUDIO)),
        ID_MICROPHONE if clicked => change(|s| s.microphone = checked(ID_MICROPHONE)),
        ID_KEYS if clicked => change(|s| s.keys_enabled = checked(ID_KEYS)),
        ID_CLICKS if clicked => change(|s| s.click_ripple = checked(ID_CLICKS)),
        id if clicked && (ID_ANCHOR..ID_ANCHOR + 9).contains(&id) => {
            change(|s| s.keys_anchor = Anchor::ALL[(id - ID_ANCHOR) as usize])
        }
        id if clicked && (ID_SIZE..ID_SIZE + 3).contains(&id) => {
            change(|s| s.keys_size = SIZES[(id - ID_SIZE) as usize])
        }
        id if clicked && (ID_QUALITY..ID_QUALITY + 3).contains(&id) => {
            change(|s| s.quality = QUALITIES[(id - ID_QUALITY) as usize])
        }
        ID_FPS30 if clicked => change(|s| s.fps = 30),
        ID_FPS60 if clicked => change(|s| s.fps = 60),
        ID_THEME if code == CBN_SELCHANGE => {
            let index = send(item(ID_THEME), CB_GETCURSEL, 0, 0);
            if let Some(theme) = usize::try_from(index).ok().and_then(|i| THEMES.get(i)) {
                change(|s| s.keys_theme = *theme);
            }
        }
        ID_MAX if code == EN_CHANGE => {
            let mut text = [0u16; 8];
            let length = unsafe { GetWindowTextW(item(ID_MAX), &mut text) } as usize;
            let value = String::from_utf16_lossy(&text[..length]).parse::<u32>();
            if let Ok(value) = value
                && (MAX_RANGE.0..=MAX_RANGE.1).contains(&value)
            {
                change(|s| s.keys_max = value);
            }
        }
        ID_BG | ID_FG if clicked => {
            let s = tray::settings();
            let current = if id == ID_BG { s.keys_bg } else { s.keys_fg };
            if let Some(color) = choose_color(window, current) {
                change(|s| *(if id == ID_BG { &mut s.keys_bg } else { &mut s.keys_fg }) = color);
            }
        }
        ID_CHANGE_DIR if clicked => {
            let current = output::dir(&tray::settings());
            if let Some(dir) = pick_folder(window, current) {
                change(|s| s.dir = dir.display().to_string());
            }
        }
        ID_OPEN_DIR if clicked => {
            if let Some(dir) = output::dir(&tray::settings())
                && std::fs::create_dir_all(&dir).is_ok()
            {
                unsafe {
                    ShellExecuteW(
                        None,
                        w!("open"),
                        &HSTRING::from(dir.as_os_str()),
                        None,
                        None,
                        SW_SHOWNORMAL,
                    );
                }
            }
        }
        ID_UPDATE if clicked => start_update_check(window),
        id if (ID_HOTKEY..ID_HOTKEY + 3).contains(&id) => {
            let index = (id - ID_HOTKEY) as usize;
            if code == EN_SETFOCUS {
                tray::pause_hotkeys(true);
                let prompt = ui(|u| u.lang.pick("请按下组合键…（Esc 取消）", "Press keys… (Esc cancels)"));
                set_text(id, prompt.unwrap_or_default());
            } else if code == EN_KILLFOCUS {
                tray::pause_hotkeys(false);
                set_text(id, &spaced(tray::settings().hotkeys[index]));
            }
        }
        _ => {}
    }
}

/// A drag saves once, when the thumb is released (`TB_THUMBPOSITION`), not on every step.
fn on_scroll(control: HWND, code: u32) {
    let save = match code {
        TB_ENDTRACK => return,
        TB_THUMBTRACK => false,
        _ => true,
    };
    let id = unsafe { GetDlgCtrlID(control) };
    let position = send(control, TBM_GETPOS, 0, 0) as u32;
    match id {
        ID_MARGIN => apply(|s| s.keys_margin_pct = position, save),
        ID_OPACITY => apply(|s| s.keys_opacity = position, save),
        ID_LINGER => apply(|s| s.keys_linger_ms = position * 500, save),
        _ => {}
    }
}

/// A hotkey box takes every key press itself and shows the combination instead of typing it.
unsafe extern "system" fn hotkey_box_proc(
    control: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    _id: usize,
    index: usize,
) -> LRESULT {
    match message {
        WM_GETDLGCODE => LRESULT((DLGC_WANTALLKEYS | DLGC_WANTCHARS) as isize),
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            on_hotkey_key(control, index, wparam.0 as u16);
            LRESULT(0)
        }
        WM_CHAR | WM_SYSCHAR | WM_DEADCHAR | WM_SYSDEADCHAR | WM_KEYUP | WM_SYSKEYUP | WM_PASTE | WM_CUT | WM_CLEAR
        | WM_UNDO | WM_CONTEXTMENU => LRESULT(0),
        _ => unsafe { DefSubclassProc(control, message, wparam, lparam) },
    }
}

fn modifiers() -> u8 {
    let down = |vk: VIRTUAL_KEY| unsafe { GetKeyState(vk.0 as i32) } < 0;
    let mut mods = 0;
    for (vk, flag) in [
        (VK_CONTROL, CTRL),
        (VK_MENU, ALT),
        (VK_SHIFT, SHIFT),
        (VK_LWIN, WIN),
        (VK_RWIN, WIN),
    ] {
        if down(vk) {
            mods |= flag;
        }
    }
    mods
}

fn on_hotkey_key(control: HWND, index: usize, vk: u16) {
    let (Some(window), Some(lang)) = (window(), ui(|u| u.lang)) else {
        return;
    };
    let id = ID_HOTKEY + index as i32;
    let mods = modifiers();
    unsafe {
        if mods == 0 && vk == VK_ESCAPE.0 {
            let _ = SetFocus(Some(window));
            return;
        }
        if mods == 0 && vk == VK_TAB.0 {
            if let Ok(next) = GetNextDlgTabItem(window, Some(control), false) {
                let _ = SetFocus(Some(next));
            }
            return;
        }
    }
    let modifier_keys = [
        VK_CONTROL,
        VK_MENU,
        VK_SHIFT,
        VK_LWIN,
        VK_RWIN,
        VK_LCONTROL,
        VK_RCONTROL,
        VK_LMENU,
        VK_RMENU,
        VK_LSHIFT,
        VK_RSHIFT,
    ];
    if modifier_keys.iter().any(|k| k.0 == vk) {
        let names = [(CTRL, "Ctrl"), (WIN, "Win"), (ALT, "Alt"), (SHIFT, "Shift")];
        let held: Vec<&str> = names.iter().filter(|(m, _)| mods & m != 0).map(|(_, n)| *n).collect();
        set_text(id, &format!("{} + …", held.join(" + ")));
        return;
    }
    let Some(hotkey) = Hotkey::from_keys(mods, vk) else {
        let text = if mods & (CTRL | ALT | WIN) == 0 {
            lang.pick("需要包含 Ctrl、Win 或 Alt", "Must include Ctrl, Win or Alt")
        } else {
            lang.pick("不支持这个键", "This key is not supported")
        };
        set_text(id, text);
        return;
    };
    let names = [
        lang.pick("录制桌面", "Screen"),
        lang.pick("录制窗口", "Window"),
        lang.pick("录制区域", "Region"),
    ];
    let current = tray::settings().hotkeys;
    let conflict = match (0..3).find(|&j| j != index && current[j] == hotkey) {
        Some(j) => {
            Some(format!("{} {}", spaced(hotkey), lang.pick("与", "is used by ")) + names[j] + lang.pick("相同", ""))
        }
        None if !tray::hotkey_free(hotkey) => Some(format!(
            "{} {}",
            spaced(hotkey),
            lang.pick("已被占用，请换一个", "is already in use. Choose another.")
        )),
        None => None,
    };
    if conflict.is_none() {
        tray::update(|s| s.hotkeys[index] = hotkey);
    }
    ui(|u| u.conflicts[index] = conflict);
    show_controls();
    unsafe {
        let _ = SetFocus(Some(window));
    }
}

fn choose_color(owner: HWND, rgb: u32) -> Option<u32> {
    CUSTOM_COLORS.with_borrow_mut(|custom| {
        let mut dialog = CHOOSECOLORW {
            lStructSize: size_of::<CHOOSECOLORW>() as u32,
            hwndOwner: owner,
            rgbResult: bgr(rgb),
            lpCustColors: custom.as_mut_ptr(),
            Flags: CC_RGBINIT | CC_FULLOPEN,
            ..Default::default()
        };
        unsafe { ChooseColorW(&mut dialog) }
            .as_bool()
            .then(|| bgr(dialog.rgbResult.0).0)
    })
}

fn pick_folder(owner: HWND, current: Option<PathBuf>) -> Option<PathBuf> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let dialog: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let options = dialog.GetOptions().ok()?;
        dialog
            .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
            .ok()?;
        if let Some(current) = current.filter(|c| c.is_dir())
            && let Ok(folder) =
                SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(current.as_os_str()), None)
        {
            let _ = dialog.SetFolder(&folder);
        }
        dialog.Show(Some(owner)).ok()?;
        let path = dialog.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const _));
        text.map(PathBuf::from)
    }
}

struct Internet(*mut core::ffi::c_void);

impl Drop for Internet {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

/// The newest release, from where GitHub redirects the latest-release page.
fn latest_release() -> Option<update::Version> {
    unsafe {
        let session = Internet(WinHttpOpen(
            w!("Recwren"),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            return None;
        }
        WinHttpSetTimeouts(session.0, 5000, 5000, 10_000, 10_000).ok()?;
        let connect = Internet(WinHttpConnect(
            session.0,
            &HSTRING::from(update::HOST),
            INTERNET_DEFAULT_HTTPS_PORT,
            0,
        ));
        if connect.0.is_null() {
            return None;
        }
        let request = Internet(WinHttpOpenRequest(
            connect.0,
            w!("HEAD"),
            &HSTRING::from(update::PATH),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if request.0.is_null() {
            return None;
        }
        let never = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes();
        WinHttpSetOption(Some(request.0), WINHTTP_OPTION_REDIRECT_POLICY, Some(&never)).ok()?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0).ok()?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut()).ok()?;
        let mut location = [0u16; 1024];
        let mut bytes = size_of_val(&location) as u32;
        WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_LOCATION,
            PCWSTR::null(),
            Some(location.as_mut_ptr() as *mut core::ffi::c_void),
            &mut bytes,
            std::ptr::null_mut(),
        )
        .ok()?;
        update::version_from_location(&String::from_utf16_lossy(&location[..bytes as usize / 2]))
    }
}

fn start_update_check(window: HWND) {
    let Some((request, lang)) = ui(|u| {
        u.update_request += 1;
        u.update_url = None;
        (u.update_request, u.lang)
    }) else {
        return;
    };
    unsafe {
        let _ = EnableWindow(item(ID_UPDATE), false);
    }
    set_text(ID_UPDATE_STATUS, lang.pick("正在检查…", "Checking…"));
    let raw = window.0 as isize;
    std::thread::spawn(move || {
        let packed = latest_release().map_or(-1, |(a, b, c)| ((a as isize) << 40) | ((b as isize) << 20) | c as isize);
        let window = HWND(raw as *mut core::ffi::c_void);
        unsafe {
            let _ = PostMessageW(Some(window), WM_UPDATE_RESULT, WPARAM(request), LPARAM(packed));
        }
    });
}

fn on_update_result(request: usize, packed: isize) {
    let Some((current, lang)) = ui(|u| (u.update_request, u.lang)) else {
        return;
    };
    if request != current {
        return;
    }
    unsafe {
        let _ = EnableWindow(item(ID_UPDATE), true);
    }
    let latest = (packed >= 0).then_some({
        (
            (packed >> 40) as u32,
            ((packed >> 20) & 0xfffff) as u32,
            (packed & 0xfffff) as u32,
        )
    });
    let text = match latest {
        None => lang
            .pick("检查失败，请稍后再试", "Couldn't check. Try again later.")
            .to_string(),
        Some(latest) if update::parse(env!("CARGO_PKG_VERSION")).is_some_and(|v| v < latest) => {
            ui(|u| u.update_url = Some(update::url(latest)));
            let version = format!("{}.{}.{}", latest.0, latest.1, latest.2);
            match lang {
                Lang::Zh => format!("发现新版本 {version}，<a>前往下载</a>"),
                Lang::En => format!("Version {version} is available. <a>Download</a>"),
            }
        }
        Some(_) => lang.pick("已是最新版本", "You are up to date").to_string(),
    };
    set_text(ID_UPDATE_STATUS, &text);
}

fn on_notify(header: &NMHDR) {
    if header.idFrom == ID_TAB as usize && header.code == TCN_SELCHANGE {
        let page = send(header.hwndFrom, TCM_GETCURSEL, 0, 0).max(0) as usize;
        ui(|u| u.page = page);
        show_controls();
    } else if header.idFrom == ID_UPDATE_STATUS as usize
        && (header.code == NM_CLICK || header.code == NM_RETURN)
        && let Some(url) = ui(|u| u.update_url.clone()).flatten()
    {
        unsafe {
            ShellExecuteW(None, w!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL);
        }
    }
}

/// Samples the middle of the tab page as the tab control draws it.
fn pane_color(tab: HWND) -> COLORREF {
    let fallback = COLORREF(unsafe { GetSysColor(COLOR_WINDOW) });
    unsafe {
        let mut rect = RECT::default();
        if GetClientRect(tab, &mut rect).is_err() || rect.right < 2 || rect.bottom < 2 {
            return fallback;
        }
        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bitmap = CreateCompatibleBitmap(screen, rect.right, rect.bottom);
        ReleaseDC(None, screen);
        let old = SelectObject(dc, bitmap.into());
        send(
            tab,
            WM_PRINTCLIENT,
            dc.0 as usize,
            (PRF_CLIENT | PRF_ERASEBKGND) as isize,
        );
        let color = GetPixel(dc, rect.right / 2, rect.bottom * 3 / 4);
        SelectObject(dc, old);
        let _ = DeleteObject(bitmap.into());
        let _ = DeleteDC(dc);
        if color.0 == CLR_INVALID { fallback } else { color }
    }
}

fn update_pane() {
    let color = pane_color(item(ID_TAB));
    let brush = unsafe { CreateSolidBrush(color) };
    if let Some(old) = ui(|u| std::mem::replace(&mut u.pane, (color, brush)).1)
        && !old.is_invalid()
    {
        unsafe {
            let _ = DeleteObject(old.into());
        }
    }
}

/// Text and background colours of labels and buttons: white inside the tabs, red conflicts, gray hints.
fn control_color(dc: HDC, control: HWND) -> Option<LRESULT> {
    let id = unsafe { GetDlgCtrlID(control) };
    let (in_tab, banner, bg, fg, pane) = ui(|u| {
        let spec = u.controls.iter().position(|c| *c == control).map(|i| &u.specs[i]);
        (
            spec.is_some_and(|s| s.page.is_some()),
            u.banner_brush,
            u.bg_brush,
            u.fg_brush,
            u.pane,
        )
    })?;
    unsafe {
        match id {
            ID_BANNER => {
                SetTextColor(dc, BANNER_TEXT);
                SetBkColor(dc, BANNER_BACK);
                return Some(LRESULT(banner.0 as isize));
            }
            ID_BG_SWATCH => return Some(LRESULT(bg.0 as isize)),
            ID_FG_SWATCH => return Some(LRESULT(fg.0 as isize)),
            ID_DIR => return None,
            id if (ID_CONFLICT..ID_CONFLICT + 3).contains(&id) => {
                SetTextColor(dc, RED_TEXT);
            }
            id if (ID_HINT..ID_KEY_LABEL).contains(&id) || (ID_SIZE_ESTIMATE..ID_SIZE_ESTIMATE + 3).contains(&id) => {
                SetTextColor(dc, GRAY_TEXT);
            }
            _ => {}
        }
        if in_tab {
            SetBkColor(dc, pane.0);
            return Some(LRESULT(pane.1.0 as isize));
        }
        SetBkColor(dc, COLORREF(GetSysColor(COLOR_BTNFACE)));
        Some(LRESULT(GetSysColorBrush(COLOR_BTNFACE).0 as isize))
    }
}

unsafe extern "system" fn window_proc(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match message {
            WM_COMMAND => {
                if lparam.0 != 0 {
                    on_command(window, (wparam.0 & 0xffff) as i32, (wparam.0 >> 16) as u32);
                }
                LRESULT(0)
            }
            WM_HSCROLL => {
                on_scroll(HWND(lparam.0 as *mut core::ffi::c_void), (wparam.0 & 0xffff) as u32);
                LRESULT(0)
            }
            WM_NOTIFY => {
                on_notify(&*(lparam.0 as *const NMHDR));
                LRESULT(0)
            }
            WM_CTLCOLORSTATIC | WM_CTLCOLORBTN => {
                let dc = HDC(wparam.0 as *mut core::ffi::c_void);
                control_color(dc, HWND(lparam.0 as *mut core::ffi::c_void))
                    .unwrap_or_else(|| DefWindowProcW(window, message, wparam, lparam))
            }
            WM_TIMER if wparam.0 == TIMER_PREVIEW => {
                let _ = InvalidateRect(Some(item(ID_PREVIEW)), None, false);
                LRESULT(0)
            }
            WM_UPDATE_RESULT => {
                on_update_result(wparam.0, lparam.0);
                LRESULT(0)
            }
            WM_DPICHANGED => {
                let r = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    window,
                    None,
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                super::icon::set_window_icons(window, true);
                layout();
                LRESULT(0)
            }
            WM_THEMECHANGED | WM_SYSCOLORCHANGE => {
                update_pane();
                let _ = RedrawWindow(Some(window), None, None, RDW_INVALIDATE | RDW_ERASE | RDW_ALLCHILDREN);
                DefWindowProcW(window, message, wparam, lparam)
            }
            WM_CLOSE => {
                let _ = DestroyWindow(window);
                LRESULT(0)
            }
            WM_DESTROY => {
                let _ = KillTimer(Some(window), TIMER_PREVIEW);
                super::icon::set_window_icons(window, false);
                WINDOW.set(None);
                if let Some(u) = UI.take() {
                    for object in [
                        u.font.into(),
                        u.banner_brush.into(),
                        u.bg_brush.into(),
                        u.fg_brush.into(),
                        u.pane.1.into(),
                    ] {
                        let _ = DeleteObject(object);
                    }
                }
                // The window may close while a hotkey box has focus.
                tray::pause_hotkeys(false);
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}

enum Demo {
    Down(u16),
    Up(u16),
    Click(Button, f32, f32),
}

/// A loop of typing and clicks like the mockup's, in milliseconds, and its length.
fn demo() -> (Vec<(u64, Demo)>, u64) {
    let mut script = vec![(300, Demo::Click(Button::Left, 0.3, 0.45))];
    let mut t = 800;
    for vk in b"HELLO" {
        script.push((t, Demo::Down(u16::from(*vk))));
        script.push((t + 80, Demo::Up(u16::from(*vk))));
        t += 180;
    }
    t += 520;
    script.extend([
        (t, Demo::Down(VK_CONTROL.0)),
        (t + 20, Demo::Down(u16::from(b'S'))),
        (t + 100, Demo::Up(u16::from(b'S'))),
        (t + 120, Demo::Up(VK_CONTROL.0)),
    ]);
    t += 900;
    for i in 0..12 {
        script.push((t + i * 90, Demo::Down(VK_DOWN.0)));
    }
    script.push((t + 12 * 90, Demo::Up(VK_DOWN.0)));
    t += 1600;
    script.extend([(t, Demo::Down(VK_RETURN.0)), (t + 80, Demo::Up(VK_RETURN.0))]);
    t += 700;
    script.push((t, Demo::Click(Button::Right, 0.62, 0.4)));
    t += 500;
    script.push((t, Demo::Click(Button::Middle, 0.4, 0.62)));
    t += 500;
    script.extend([
        (t, Demo::Click(Button::Left, 0.5, 0.55)),
        (t + 150, Demo::Click(Button::Left, 0.5, 0.55)),
    ]);
    (script, t + 3500)
}

/// The keys tab's preview, drawn with the recorder's own keycap painter.
struct Preview {
    factory: ID2D1Factory,
    write: IDWriteFactory,
    target: Option<ID2D1HwndRenderTarget>,
    format: Option<(i32, IDWriteTextFormat)>,
    keycaps: Keycaps,
    start: Instant,
    next: usize,
    ripples: Vec<(u64, f32, f32, Button)>,
    script: Vec<(u64, Demo)>,
    length: u64,
}

impl Preview {
    fn new(settings: &Settings) -> Option<Preview> {
        let (script, length) = demo();
        unsafe {
            Some(Preview {
                factory: D2D1CreateFactory(D2D1_FACTORY_TYPE_SINGLE_THREADED, None).ok()?,
                write: DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED).ok()?,
                target: None,
                format: None,
                keycaps: Keycaps::new(&settings.hotkeys, settings.keys_max, settings.keys_linger_ms),
                start: Instant::now(),
                next: 0,
                ripples: Vec::new(),
                script,
                length,
            })
        }
    }

    fn restart(&mut self, settings: &Settings) {
        self.keycaps = Keycaps::new(&settings.hotkeys, settings.keys_max, settings.keys_linger_ms);
        self.start = Instant::now();
        self.next = 0;
        self.ripples.clear();
    }

    /// Plays the script up to now and returns the time in it.
    fn advance(&mut self, settings: &Settings) -> u64 {
        if self.start.elapsed().as_millis() as u64 >= self.length {
            self.restart(settings);
        }
        let now = self.start.elapsed().as_millis() as u64;
        while let Some((at, event)) = self.script.get(self.next).filter(|(at, _)| *at <= now) {
            match *event {
                Demo::Down(vk) => self.keycaps.input(Input::Down(vk), *at),
                Demo::Up(vk) => self.keycaps.input(Input::Up(vk), *at),
                Demo::Click(button, x, y) => self.ripples.push((*at, x, y, button)),
            }
            self.next += 1;
        }
        self.ripples.retain(|r| now < r.0 + overlay::RIPPLE_MS);
        now
    }

    fn paint(&mut self, control: HWND, settings: &Settings, lang: Lang) -> windows::core::Result<()> {
        let now = self.advance(settings);
        let mut rect = RECT::default();
        unsafe { GetClientRect(control, &mut rect)? };
        let frame = Size::new(rect.right.max(1) as u32, rect.bottom.max(1) as u32);
        let target = match &self.target {
            Some(target) => target.clone(),
            None => {
                let props = D2D1_RENDER_TARGET_PROPERTIES {
                    r#type: D2D1_RENDER_TARGET_TYPE_SOFTWARE,
                    dpiX: 96.0,
                    dpiY: 96.0,
                    ..Default::default()
                };
                let window = D2D1_HWND_RENDER_TARGET_PROPERTIES {
                    hwnd: control,
                    pixelSize: D2D_SIZE_U {
                        width: frame.width,
                        height: frame.height,
                    },
                    presentOptions: D2D1_PRESENT_OPTIONS_NONE,
                };
                let target = unsafe { self.factory.CreateHwndRenderTarget(&props, &window)? };
                self.target = Some(target.clone());
                target
            }
        };
        let options = overlay_options(settings, lang);
        let cap = cap_height(options.size, frame);
        if self.format.as_ref().is_none_or(|(size, _)| *size != cap) {
            self.format = Some((cap, overlay::text_format(&self.write, cap as f32 * overlay::KEY_TEXT)?));
        }
        let Some((_, format)) = &self.format else { return Ok(()) };
        let (w, h) = (frame.width as f32, frame.height as f32);
        let area = |l: f32, t: f32, r: f32, b: f32| D2D_RECT_F {
            left: w * l,
            top: h * t,
            right: w * r,
            bottom: h * b,
        };
        unsafe {
            target.BeginDraw();
            target.Clear(Some(&overlay::rgba([0.89, 0.91, 0.94], 1.0)));
            let brush = target.CreateSolidColorBrush(&overlay::rgba([1.0; 3], 1.0), None);
            if let Ok(brush) = &brush {
                target.FillRectangle(&area(0.06, 0.08, 0.94, 0.92), brush);
                brush.SetColor(&overlay::rgba([0.84, 0.86, 0.9], 1.0));
                target.FillRectangle(&area(0.06, 0.08, 0.94, 0.17), brush);
                for (i, length) in [0.6, 0.45, 0.7, 0.35].iter().enumerate() {
                    let top = 0.26 + i as f32 * 0.12;
                    target.FillRectangle(&area(0.1, top, 0.1 + length, top + 0.05), brush);
                }
                if options.clicks {
                    for (at, x, y, button) in &self.ripples {
                        let progress = (now - at) as f32 / overlay::RIPPLE_MS as f32;
                        let (radius, stroke, color, alpha) = overlay::ripple(progress, cap as f32, *button);
                        brush.SetColor(&overlay::rgba(color, alpha));
                        let ellipse = D2D1_ELLIPSE {
                            point: windows::Foundation::Numerics::Vector2 { x: w * x, y: h * y },
                            radiusX: radius,
                            radiusY: radius,
                        };
                        target.DrawEllipse(&ellipse, brush, stroke, None);
                    }
                }
            }
            let keys = Keys {
                write: &self.write,
                format,
                options: &options,
                frame,
                cap,
                margin: frame.height as i32 * options.margin_pct as i32 / 100,
            };
            let painted = if options.keys {
                overlay::paint_keycaps(&target, &keys, &self.keycaps.shown(now), true).map(|_| ())
            } else {
                Ok(())
            };
            let ended = target.EndDraw(None, None);
            brush?;
            painted?;
            ended
        }
    }
}

unsafe extern "system" fn preview_proc(control: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    unsafe {
        match message {
            WM_PAINT => {
                let settings = tray::settings();
                ui(|u| {
                    if u.preview.is_none() {
                        u.preview = Preview::new(&settings);
                    }
                    let lang = u.lang;
                    if let Some(preview) = &mut u.preview
                        && preview.paint(control, &settings, lang).is_err()
                    {
                        preview.target = None;
                    }
                });
                let _ = ValidateRect(Some(control), None);
                LRESULT(0)
            }
            WM_SIZE => {
                ui(|u| {
                    if let Some(preview) = &mut u.preview {
                        preview.target = None;
                    }
                });
                LRESULT(0)
            }
            _ => DefWindowProcW(control, message, wparam, lparam),
        }
    }
}
