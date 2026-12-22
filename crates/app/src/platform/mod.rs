mod capture;
mod config;
pub mod console;
mod d3d;
mod encode;
pub mod hotkey;
mod icon;
mod monitor;
mod output;
pub mod record_cli;
mod recorder;
mod single_instance;
pub mod tray;
mod video;
mod window;

use std::time::Instant;

use recwren_core::lang::Lang;
use recwren_core::recorder_state::Mode;
use recwren_core::settings::Settings;

use recorder::Target;
use window::{Seen, Window};

/// The recording a hotkey or `recwren record <mode>` asks for; shared by the tray and the CLI.
fn request_for(
    mode: Mode,
    settings: &Settings,
    include_taskbar: bool,
    lang: Lang,
    requested_at: Instant,
) -> Result<recorder::Request, String> {
    let (monitor, target, label) = match mode {
        Mode::Desktop => {
            let monitor = monitor::under_cursor().ok_or("cannot find the monitor under the cursor")?;
            let area = monitor::desktop_area(&monitor, include_taskbar);
            (monitor, Target::Area(area), lang.pick("桌面", "desktop").to_string())
        }
        Mode::Window => {
            let none = || {
                lang.pick("没有可录制的窗口", "There is no window to record")
                    .to_string()
            };
            let window = Window::foreground().ok_or_else(none)?;
            let Seen::Shown { monitor, .. } = window.look() else {
                return Err(none());
            };
            let mut label = window.app_name();
            if label.is_empty() {
                label = lang.pick("窗口", "window").to_string();
            }
            (monitor, Target::Window(window), label)
        }
        Mode::Region => return Err("region recording is not implemented yet".into()),
    };
    Ok(recorder::Request {
        monitor,
        target,
        fps: settings.fps,
        quality: settings.quality,
        dir: output::dir(settings).ok_or("cannot find the Videos folder")?,
        label,
        max_duration: None,
        requested_at,
    })
}
