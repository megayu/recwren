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

use std::time::Instant;

use recwren_core::lang::Lang;
use recwren_core::settings::Settings;

/// A desktop recording of the monitor under the cursor; shared by the hotkey and the CLI.
fn desktop_request(
    settings: &Settings,
    include_taskbar: bool,
    lang: Lang,
    requested_at: Instant,
) -> Result<recorder::Request, String> {
    let monitor = monitor::under_cursor().ok_or("cannot find the monitor under the cursor")?;
    Ok(recorder::Request {
        monitor,
        area: monitor::desktop_area(&monitor, include_taskbar),
        fps: settings.fps,
        quality: settings.quality,
        dir: output::dir(settings).ok_or("cannot find the Videos folder")?,
        label: lang.pick("桌面", "desktop").to_string(),
        max_duration: None,
        requested_at,
    })
}
