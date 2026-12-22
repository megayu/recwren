mod audio;
mod capture;
mod config;
pub mod console;
mod d3d;
mod encode;
pub mod hotkey;
mod icon;
mod input;
mod monitor;
mod output;
mod overlay;
pub mod record_cli;
mod recorder;
mod region_picker;
mod settings_window;
mod signals;
mod single_instance;
mod toast;
pub mod tray;
mod video;
mod window;

use std::time::Instant;

use recwren_core::geometry::Rect;
use recwren_core::lang::Lang;
use recwren_core::recorder_state::Mode;
use recwren_core::region::LastRegion;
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
    region: Option<Rect>,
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
        Mode::Region => {
            let area = region.ok_or("no region was selected")?;
            let monitor = monitor::containing(area).ok_or("cannot find the monitor of the region")?;
            (monitor, Target::Area(area), lang.pick("区域", "region").to_string())
        }
    };
    let started = lang.pick("开始录制", "Recording started");
    let start_tip = match &target {
        Target::Window(window) => match window.title().chars().take(60).collect::<String>() {
            title if title.is_empty() => started.to_string(),
            title => format!("{started} · {title}"),
        },
        Target::Area(_) => match monitor::number(&monitor) {
            Some(n) => format!("{started} · {} {n}", lang.pick("屏幕", "Display")),
            None => started.to_string(),
        },
    };
    Ok(recorder::Request {
        start_tip,
        monitor,
        target,
        fps: settings.fps,
        quality: settings.quality,
        dir: output::dir(settings).ok_or("cannot find the Videos folder")?,
        label,
        max_duration: None,
        system_audio: settings.system_audio,
        microphone: settings.microphone,
        requested_at,
        overlay: overlay_options(settings, lang),
    })
}

/// The overlay as the settings ask for; shared by recordings and the settings preview.
fn overlay_options(settings: &Settings, lang: Lang) -> overlay::Options {
    overlay::Options {
        keys: settings.keys_enabled,
        clicks: settings.click_ripple,
        anchor: settings.keys_anchor,
        margin_pct: settings.keys_margin_pct,
        size: settings.keys_size,
        theme: settings.keys_theme,
        bg: settings.keys_bg,
        fg: settings.keys_fg,
        opacity: settings.keys_opacity,
        max: settings.keys_max,
        linger_ms: settings.keys_linger_ms,
        hotkeys: settings.hotkeys.to_vec(),
        minimized_text: lang.pick("窗口已最小化", "Window minimized").to_string(),
    }
}

/// Shows the region picker on the monitor under the cursor and remembers the choice in `settings` and
/// the INI file. Returns the area in virtual-desktop coordinates.
fn pick_region(settings: &mut Settings, config_file: Option<&str>, lang: Lang) -> Option<Rect> {
    let monitor = monitor::under_cursor()?;
    let path = monitor::device_path(&monitor);
    let size = monitor.rect.size();
    let last = LastRegion::parse(&settings.last_region).and_then(|l| l.on(&path, size));
    let rect = region_picker::pick(&monitor, last, lang)?;
    settings.last_region = LastRegion {
        monitor: path,
        monitor_size: size,
        rect,
    }
    .to_ini();
    config::save(config_file, settings);
    Some(rect.offset(monitor.rect.left, monitor.rect.top))
}
