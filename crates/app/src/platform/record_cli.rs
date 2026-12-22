//! `recwren record <mode> --seconds <n>`: the same recorder the hotkeys use, stopped by a duration.

use std::time::{Duration, Instant};

use recwren_core::cli::exit;
use recwren_core::lang::Lang;
use recwren_core::recorder_state::Mode;
use windows::Win32::Globalization::GetUserDefaultUILanguage;

use super::recorder::{self, End, Outcome};
use super::{config, pick_region, request_for};

pub fn run(mode: Mode, seconds: u32, config_file: Option<&str>, json: bool) -> i32 {
    let mut settings = config::load(config_file).settings;
    let lang = settings
        .lang
        .unwrap_or_else(|| Lang::from_langid(unsafe { GetUserDefaultUILanguage() }));
    let region = if mode == Mode::Region {
        let Some(area) = pick_region(&mut settings, config_file, lang) else {
            eprintln!("recwren: region selection cancelled");
            return exit::FAILURE;
        };
        Some(area)
    } else {
        None
    };
    let request = match request_for(mode, &settings, settings.desktop_taskbar, lang, Instant::now(), region) {
        Ok(mut request) => {
            request.max_duration = Some(Duration::from_secs(u64::from(seconds)));
            request
        }
        Err(e) => {
            eprintln!("recwren: {e}");
            return exit::FAILURE;
        }
    };
    let outcome = recorder::start(request, || {}).wait();
    if json {
        println!("{}", to_json(&outcome));
    } else {
        print_text(&outcome);
    }
    if outcome.file.is_some() && outcome.error.is_none() {
        exit::OK
    } else {
        exit::FAILURE
    }
}

fn print_text(o: &Outcome) {
    if let Some(file) = &o.file {
        println!("saved {}", file.display());
        println!(
            "{}x{} at {} fps, {} ms, {} frames, {} dropped, {} bytes",
            o.width, o.height, o.fps, o.duration_ms, o.frames, o.dropped, o.bytes
        );
        let kind = if o.hardware { "hardware" } else { "software" };
        println!(
            "encoder {} ({kind}) on {}, first frame after {} ms",
            o.encoder, o.adapter, o.first_frame_ms
        );
    }
    if let Some(e) = &o.error {
        eprintln!("recwren: {e}");
    }
}

fn end_name(end: End) -> &'static str {
    match end {
        End::Stopped => "stopped",
        End::Duration => "duration",
        End::DiskLow => "disk-low",
        End::WindowClosed => "window-closed",
        End::Failed => "failed",
    }
}

fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\u{5c}\""),
            '\u{5c}' => out.push_str("\u{5c}\u{5c}"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\u{5c}u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn to_json(o: &Outcome) -> String {
    let file = o
        .file
        .as_ref()
        .map_or("null".into(), |f| json_string(&f.to_string_lossy()));
    let error = o.error.as_deref().map_or("null".into(), json_string);
    format!(
        "{{\"file\":{file},\"width\":{},\"height\":{},\"fps\":{},\"duration_ms\":{},\"frames\":{},\"dropped\":{},\"bytes\":{},\"first_frame_ms\":{},\"encoder\":{},\"hardware\":{},\"adapter\":{},\"end\":\"{}\",\"error\":{error}}}",
        o.width,
        o.height,
        o.fps,
        o.duration_ms,
        o.frames,
        o.dropped,
        o.bytes,
        o.first_frame_ms,
        json_string(&o.encoder),
        o.hardware,
        json_string(&o.adapter),
        end_name(o.end),
    )
}
