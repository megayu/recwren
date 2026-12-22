//! Region picker: freezes the monitor under the cursor, dims it and lets the user drag a selection.
//! Coordinates are physical pixels relative to the monitor; the window covers it exactly.

use std::cell::RefCell;

use recwren_core::geometry::{Rect, Size};
use recwren_core::lang::Lang;
use recwren_core::region::{self, Grip, PRESETS};
use windows::Win32::Foundation::{COLORREF, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::*;
use windows::core::{PCWSTR, w};

use super::monitor::Monitor;

pub const WINDOW_CLASS: PCWSTR = w!("RecwrenRegionPicker");

#[derive(Clone, Copy, PartialEq, Eq)]
enum Item {
    Label,
    Preset(Size),
    Start,
    Cancel,
}

struct Shot {
    dc: HDC,
    bitmap: HBITMAP,
    pixels: *mut u32,
    size: Size,
}

impl Shot {
    /// Copies the monitor as it is now; the picker shows this frozen image.
    unsafe fn take(monitor: Rect) -> Option<Shot> {
        unsafe {
            let size = monitor.size();
            let screen = GetDC(None);
            let (dc, bitmap, pixels) = dib(screen, size)?;
            let ok = BitBlt(
                dc,
                0,
                0,
                size.width as i32,
                size.height as i32,
                Some(screen),
                monitor.left,
                monitor.top,
                SRCCOPY | CAPTUREBLT,
            );
            ReleaseDC(None, screen);
            let shot = Shot {
                dc,
                bitmap,
                pixels,
                size,
            };
            ok.ok().map(|_| shot)
        }
    }

    fn row(&self, y: i32) -> &[u32] {
        let w = self.size.width as usize;
        unsafe { std::slice::from_raw_parts(self.pixels.add(y as usize * w), w) }
    }
}

impl Drop for Shot {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteDC(self.dc);
            let _ = DeleteObject(self.bitmap.into());
        }
    }
}

/// A top-down 32-bit DIB selected into a new memory DC.
unsafe fn dib(like: HDC, size: Size) -> Option<(HDC, HBITMAP, *mut u32)> {
    unsafe {
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size.width as i32,
                biHeight: -(size.height as i32),
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let bitmap = CreateDIBSection(Some(like), &info, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let dc = CreateCompatibleDC(Some(like));
        SelectObject(dc, bitmap.into());
        Some((dc, bitmap, bits.cast()))
    }
}

struct Picker {
    shot: Shot,
    bounds: Rect,
    selection: Option<Rect>,
    drag: Option<(Grip, Rect, (i32, i32))>,
    dpi: i32,
    font: HFONT,
    lang: Lang,
    done: Option<bool>,
}

thread_local! {
    static PICKER: RefCell<Option<Picker>> = const { RefCell::new(None) };
}

fn with<T>(f: impl FnOnce(&mut Picker) -> T) -> Option<T> {
    PICKER.with_borrow_mut(|p| p.as_mut().map(f))
}

/// True while a picker is open on this thread; hotkeys are ignored meanwhile.
pub fn is_open() -> bool {
    PICKER.with_borrow(|p| p.is_some())
}

/// Shows the picker on `monitor` with `last` preselected and runs until Enter, double-click or Start
/// (the selection) or Esc and Cancel (None).
pub fn pick(monitor: &Monitor, last: Option<Rect>, lang: Lang) -> Option<Rect> {
    if is_open() {
        return None;
    }
    let m = monitor.rect;
    let shot = unsafe { Shot::take(m)? };
    let bounds = Rect::new(0, 0, m.width(), m.height());
    unsafe {
        let instance = GetModuleHandleW(None).unwrap_or_default();
        let class = WNDCLASSW {
            style: CS_DBLCLKS,
            lpfnWndProc: Some(proc_),
            hInstance: instance.into(),
            lpszClassName: WINDOW_CLASS,
            ..Default::default()
        };
        RegisterClassW(&class);
        PICKER.set(Some(Picker {
            shot,
            bounds,
            selection: last.filter(|r| r.intersect(bounds) == *r && !r.is_empty()),
            drag: None,
            dpi: 96,
            font: HFONT::default(),
            lang,
            done: None,
        }));
        let window = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
            WINDOW_CLASS,
            w!("Recwren"),
            WS_POPUP,
            m.left,
            m.top,
            m.width(),
            m.height(),
            None,
            None,
            Some(instance.into()),
            None,
        );
        let Ok(window) = window else {
            PICKER.set(None);
            return None;
        };
        let dpi = GetDpiForWindow(window).max(96) as i32;
        let font = CreateFontW(
            -(13 * dpi / 96),
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            CLEARTYPE_QUALITY,
            0,
            w!("Segoe UI"),
        );
        with(|p| (p.dpi, p.font) = (dpi, font));
        let _ = SetWindowDisplayAffinity(window, WDA_EXCLUDEFROMCAPTURE);
        let _ = ShowWindow(window, SW_SHOW);
        let _ = SetForegroundWindow(window);
        let mut msg = MSG::default();
        while with(|p| p.done).flatten().is_none() {
            match GetMessageW(&mut msg, None, 0, 0).0 {
                0 => {
                    PostQuitMessage(msg.wParam.0 as i32);
                    break;
                }
                -1 => break,
                _ => {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
        }
        let _ = DestroyWindow(window);
        let picker = PICKER.take()?;
        let _ = DeleteObject(picker.font.into());
        let selection = picker.selection.filter(|r| r.width() >= 2 && r.height() >= 2);
        if picker.done == Some(true) { selection } else { None }
    }
}

fn union(a: Rect, b: Rect) -> Rect {
    if a.is_empty() {
        return b;
    }
    if b.is_empty() {
        return a;
    }
    Rect::new(
        a.left.min(b.left),
        a.top.min(b.top),
        a.right.max(b.right),
        a.bottom.max(b.bottom),
    )
}

fn fill(dc: HDC, r: Rect, (red, green, blue): (u8, u8, u8)) {
    unsafe {
        let brush = CreateSolidBrush(COLORREF(
            u32::from(red) | (u32::from(green) << 8) | (u32::from(blue) << 16),
        ));
        FillRect(dc, &win(r), brush);
        let _ = DeleteObject(brush.into());
    }
}

fn win(r: Rect) -> RECT {
    RECT {
        left: r.left,
        top: r.top,
        right: r.right,
        bottom: r.bottom,
    }
}

const ACCENT: (u8, u8, u8) = (0, 120, 212);
const BUTTON: (u8, u8, u8) = (64, 64, 64);
const BAR: (u8, u8, u8) = (32, 32, 32);

impl Picker {
    fn scale(&self, v: i32) -> i32 {
        v * self.dpi / 96
    }

    /// Below the selection, else above it, else inside its bottom; at the top of the monitor without one.
    fn toolbar(&self) -> Vec<(Item, Rect)> {
        let (h, pad, gap) = (self.scale(28), self.scale(4), self.scale(8));
        let mut items = vec![(
            Item::Label,
            self.scale(if self.selection.is_some() { 110 } else { 330 }),
        )];
        for size in PRESETS {
            if region::preset(None, size, self.bounds).is_some() {
                items.push((Item::Preset(size), self.scale(84)));
            }
        }
        if self.selection.is_some() {
            items.push((Item::Start, self.scale(64)));
        }
        items.push((Item::Cancel, self.scale(64)));
        let width = items.iter().map(|(_, w)| w + pad).sum::<i32>() + pad;
        let height = h + 2 * pad;
        let (left, top) = match self.selection {
            Some(s) if s.bottom + gap + height <= self.bounds.bottom => (s.left, s.bottom + gap),
            Some(s) if s.top - gap - height >= 0 => (s.left, s.top - gap - height),
            Some(s) => (s.left + gap, s.bottom - gap - height),
            None => ((self.bounds.width() - width) / 2, self.scale(48)),
        };
        let mut x = left.clamp(0, (self.bounds.right - width).max(0)) + pad;
        items
            .into_iter()
            .map(|(item, w)| {
                let r = Rect::new(x, top + pad, x + w, top + pad + h);
                x += w + pad;
                (item, r)
            })
            .collect()
    }

    fn dirty(&self) -> Rect {
        let pad = self.scale(8);
        let bar = self.toolbar().iter().fold(Rect::default(), |a, (_, r)| union(a, *r));
        let bar = Rect::new(bar.left - pad, bar.top - pad, bar.right + pad, bar.bottom + pad);
        let sel = self.selection.map_or(Rect::default(), |s| {
            Rect::new(s.left - pad, s.top - pad, s.right + pad, s.bottom + pad)
        });
        union(bar, sel)
    }

    fn button_at(&self, x: i32, y: i32) -> Option<Item> {
        self.toolbar()
            .into_iter()
            .find(|(item, r)| *item != Item::Label && x >= r.left && x < r.right && y >= r.top && y < r.bottom)
            .map(|(item, _)| item)
    }

    fn valid(&self) -> bool {
        self.selection.is_some_and(|r| r.width() >= 2 && r.height() >= 2)
    }

    /// Returns whether a drag started, so the caller captures the mouse.
    fn press(&mut self, x: i32, y: i32) -> bool {
        if let Some(item) = self.button_at(x, y) {
            match item {
                Item::Preset(size) => self.selection = region::preset(self.selection, size, self.bounds),
                Item::Start if self.valid() => self.done = Some(true),
                Item::Cancel => self.done = Some(false),
                _ => {}
            }
            return false;
        }
        let grip = region::grip(self.selection, x, y, self.scale(6));
        let start = match (grip, self.selection) {
            (Grip::New, _) | (_, None) => Rect::new(x, y, x, y),
            (_, Some(s)) => s,
        };
        self.drag = Some((grip, start, (x, y)));
        true
    }

    fn cursor(&self, x: i32, y: i32) -> PCWSTR {
        if self.drag.is_none() && self.button_at(x, y).is_some() {
            return IDC_HAND;
        }
        let grip = self
            .drag
            .map_or_else(|| region::grip(self.selection, x, y, self.scale(6)), |d| d.0);
        match grip {
            Grip::New => IDC_CROSS,
            Grip::Move => IDC_SIZEALL,
            Grip::Edges([l, t, r, b]) if (l && t) || (r && b) => IDC_SIZENWSE,
            Grip::Edges([l, t, r, b]) if (r && t) || (l && b) => IDC_SIZENESW,
            Grip::Edges([l, _, r, _]) if l || r => IDC_SIZEWE,
            Grip::Edges(_) => IDC_SIZENS,
        }
    }

    unsafe fn paint(&self, dc: HDC, paint: RECT) {
        let r = Rect::new(paint.left, paint.top, paint.right, paint.bottom).intersect(self.bounds);
        if r.is_empty() {
            return;
        }
        unsafe {
            let Some((mem, bitmap, pixels)) = dib(dc, r.size()) else {
                return;
            };
            let w = r.width() as usize;
            let sel = self.selection.unwrap_or_default();
            for y in r.top..r.bottom {
                let src = &self.shot.row(y)[r.left as usize..r.right as usize];
                let dst = std::slice::from_raw_parts_mut(pixels.add((y - r.top) as usize * w), w);
                let (a, b) = if y >= sel.top && y < sel.bottom {
                    (
                        (sel.left - r.left).clamp(0, w as i32) as usize,
                        (sel.right - r.left).clamp(0, w as i32) as usize,
                    )
                } else {
                    (0, 0)
                };
                for (i, (d, s)) in dst.iter_mut().zip(src).enumerate() {
                    *d = if i >= a && i < b { *s } else { (s >> 1) & 0x007F_7F7F };
                }
            }
            let _ = SetViewportOrgEx(mem, -r.left, -r.top, None);
            if let Some(s) = self.selection {
                let t = self.scale(2).max(1);
                fill(mem, Rect::new(s.left - t, s.top - t, s.right + t, s.top), ACCENT);
                fill(mem, Rect::new(s.left - t, s.bottom, s.right + t, s.bottom + t), ACCENT);
                fill(mem, Rect::new(s.left - t, s.top, s.left, s.bottom), ACCENT);
                fill(mem, Rect::new(s.right, s.top, s.right + t, s.bottom), ACCENT);
            }
            self.paint_toolbar(mem);
            let _ = BitBlt(
                dc,
                r.left,
                r.top,
                r.width(),
                r.height(),
                Some(mem),
                r.left,
                r.top,
                SRCCOPY,
            );
            let _ = DeleteDC(mem);
            let _ = DeleteObject(bitmap.into());
        }
    }

    unsafe fn paint_toolbar(&self, dc: HDC) {
        let items = self.toolbar();
        let pad = self.scale(4);
        let bar = items.iter().fold(Rect::default(), |a, (_, r)| union(a, *r));
        fill(
            dc,
            Rect::new(bar.left - pad, bar.top - pad, bar.right + pad, bar.bottom + pad),
            BAR,
        );
        unsafe {
            SelectObject(dc, self.font.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, COLORREF(0x00FF_FFFF));
            for (item, r) in items {
                let text = match item {
                    Item::Label => match self.selection {
                        Some(s) => format!("{} × {}", s.width(), s.height()),
                        None => self
                            .lang
                            .pick(
                                "拖动鼠标框选区域，Enter 开始，Esc 取消",
                                "Drag to select. Enter starts, Esc cancels",
                            )
                            .to_string(),
                    },
                    Item::Preset(size) => format!("{}×{}", size.width, size.height),
                    Item::Start => self.lang.pick("开始", "Start").to_string(),
                    Item::Cancel => self.lang.pick("取消", "Cancel").to_string(),
                };
                match item {
                    Item::Label => {}
                    Item::Start => fill(dc, r, ACCENT),
                    _ => fill(dc, r, BUTTON),
                }
                let mut text: Vec<u16> = text.encode_utf16().collect();
                let mut rect = win(r);
                DrawTextW(dc, &mut text, &mut rect, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
            }
        }
    }
}

/// Applies `f` and repaints what it changed.
unsafe fn change<T>(window: HWND, f: impl FnOnce(&mut Picker) -> T) -> Option<T> {
    let (before, result, after) = with(|p| {
        let before = p.dirty();
        let result = f(p);
        (before, result, p.dirty())
    })?;
    unsafe {
        let _ = InvalidateRect(Some(window), Some(&win(before)), false);
        let _ = InvalidateRect(Some(window), Some(&win(after)), false);
    }
    Some(result)
}

unsafe extern "system" fn proc_(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let (x, y) = (
        (lparam.0 & 0xFFFF) as i16 as i32,
        ((lparam.0 >> 16) & 0xFFFF) as i16 as i32,
    );
    unsafe {
        match message {
            WM_PAINT => {
                let mut ps = PAINTSTRUCT::default();
                let dc = BeginPaint(window, &mut ps);
                with(|p| p.paint(dc, ps.rcPaint));
                let _ = EndPaint(window, &ps);
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_LBUTTONDOWN => {
                if change(window, |p| p.press(x, y)) == Some(true) {
                    SetCapture(window);
                }
                LRESULT(0)
            }
            WM_MOUSEMOVE => {
                change(window, |p| {
                    if let Some((grip, start, from)) = p.drag {
                        p.selection = Some(region::drag(grip, start, from, (x, y), p.bounds));
                    }
                });
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                change(window, |p| {
                    p.drag = None;
                    if !p.valid() {
                        p.selection = None;
                    }
                });
                let _ = ReleaseCapture();
                LRESULT(0)
            }
            WM_LBUTTONDBLCLK => {
                with(|p| {
                    let inside = p
                        .selection
                        .is_some_and(|s| x >= s.left && x < s.right && y >= s.top && y < s.bottom);
                    if inside && p.valid() {
                        p.done = Some(true);
                    }
                });
                LRESULT(0)
            }
            WM_KEYDOWN => {
                with(|p| match wparam.0 as u16 {
                    k if k == VK_RETURN.0 && p.valid() => p.done = Some(true),
                    k if k == VK_ESCAPE.0 => p.done = Some(false),
                    _ => {}
                });
                LRESULT(0)
            }
            WM_SETCURSOR => {
                let mut point = POINT::default();
                let _ = GetCursorPos(&mut point);
                let _ = ScreenToClient(window, &mut point);
                if let Some(cursor) = with(|p| p.cursor(point.x, point.y)) {
                    SetCursor(LoadCursorW(None, cursor).ok());
                }
                LRESULT(1)
            }
            WM_CLOSE => {
                with(|p| p.done = Some(false));
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}
