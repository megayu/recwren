//! Low-level keyboard and mouse hooks while recording. The hook callbacks only timestamp events into
//! a bounded queue; the video thread drains it every frame.

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::Instant;

use windows::Win32::Foundation::{LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Button {
    Left,
    Right,
    Middle,
}

#[derive(Clone, Copy, Debug)]
pub enum Event {
    Key {
        vk: u16,
        down: bool,
        at: Instant,
    },
    /// Virtual-desktop physical pixels.
    Click {
        button: Button,
        x: i32,
        y: i32,
        at: Instant,
    },
}

const QUEUE_LIMIT: usize = 256;

static QUEUE: Mutex<VecDeque<Event>> = Mutex::new(VecDeque::new());

fn push(event: Event) {
    if let Ok(mut queue) = QUEUE.lock()
        && queue.len() < QUEUE_LIMIT
    {
        queue.push_back(event);
    }
}

/// Takes the events that happened up to `until`, oldest first.
pub fn drain(until: Instant, mut each: impl FnMut(Event)) {
    let Ok(mut queue) = QUEUE.lock() else {
        return;
    };
    while let Some(event) = queue.front() {
        let at = match *event {
            Event::Key { at, .. } | Event::Click { at, .. } => at,
        };
        if at > until {
            break;
        }
        each(*event);
        queue.pop_front();
    }
}

unsafe extern "system" fn keyboard(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let info = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
        let down = match wparam.0 as u32 {
            WM_KEYDOWN | WM_SYSKEYDOWN => Some(true),
            WM_KEYUP | WM_SYSKEYUP => Some(false),
            _ => None,
        };
        if let Some(down) = down {
            push(Event::Key {
                vk: info.vkCode as u16,
                down,
                at: Instant::now(),
            });
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

unsafe extern "system" fn mouse(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code >= 0 {
        let button = match wparam.0 as u32 {
            WM_LBUTTONDOWN => Some(Button::Left),
            WM_RBUTTONDOWN => Some(Button::Right),
            WM_MBUTTONDOWN => Some(Button::Middle),
            _ => None,
        };
        if let Some(button) = button {
            let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
            push(Event::Click {
                button,
                x: info.pt.x,
                y: info.pt.y,
                at: Instant::now(),
            });
        }
    }
    unsafe { CallNextHookEx(None, code, wparam, lparam) }
}

/// The hook thread; hooks are removed when it is dropped.
pub struct Hooks {
    thread_id: u32,
    thread: Option<JoinHandle<()>>,
}

impl Hooks {
    pub fn start(keys: bool, clicks: bool) -> Option<Hooks> {
        if !keys && !clicks {
            return None;
        }
        if let Ok(mut queue) = QUEUE.lock() {
            queue.clear();
        }
        let (ready, started) = mpsc::channel();
        let thread = std::thread::spawn(move || unsafe {
            let instance = GetModuleHandleW(None).unwrap_or_default();
            let hook = |id, proc_: HOOKPROC, on| {
                if on {
                    SetWindowsHookExW(id, proc_, Some(instance.into()), 0).ok()
                } else {
                    None
                }
            };
            let hooks = [
                hook(WH_KEYBOARD_LL, Some(keyboard), keys),
                hook(WH_MOUSE_LL, Some(mouse), clicks),
            ];
            let _ = ready.send(GetCurrentThreadId());
            let mut message = MSG::default();
            while GetMessageW(&mut message, None, 0, 0).as_bool() {}
            for hook in hooks.into_iter().flatten() {
                let _ = UnhookWindowsHookEx(hook);
            }
        });
        let thread_id = started.recv().ok()?;
        Some(Hooks {
            thread_id,
            thread: Some(thread),
        })
    }
}

impl Drop for Hooks {
    fn drop(&mut self) {
        unsafe {
            let _ = PostThreadMessageW(self.thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
        }
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}
