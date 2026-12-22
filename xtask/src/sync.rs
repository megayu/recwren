//! Budget 18: sound stays in sync with the picture. The test pattern flashes while a tone plays; in
//! the recording every flash must have its tone within the budget.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_FLAGS, SND_MEMORY, SND_NODEFAULT, waveOutGetNumDevs};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;
use windows::core::PCWSTR;

use crate::Status;
use crate::decode;
use crate::pattern::{self, Pattern};
use crate::recording::{self, json_field, unescape};

const SECONDS: u32 = 30;
const FPS: u32 = 30;
const EVERY: Duration = Duration::from_millis(1500);
const LIT: Duration = Duration::from_millis(100);
const LIMIT_MS: f64 = 100.0;
const PAIR_MS: f64 = 500.0;
const LOUD: i16 = 4000;

pub fn check(exe: &Path, dir: &Path) -> Status {
    if unsafe { waveOutGetNumDevs() } == 0 {
        return Status::Skipped("no audio output device".into());
    }
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let monitor = recording::primary_monitor();
    let config = dir.join("recwren.ini");
    let ini = format!(
        "[capture]\ndesktop_taskbar=1\nsystem_audio=1\n\n[output]\nfps={FPS}\ndir={}\n",
        dir.display()
    );
    if let Err(e) = std::fs::write(&config, ini) {
        return Status::Failed(e.to_string());
    }
    unsafe {
        let _ = SetCursorPos((monitor.left + monitor.right) / 2, (monitor.top + monitor.bottom) / 2);
    }
    let pattern = Pattern::show(monitor);
    std::thread::sleep(Duration::from_millis(500));
    let tone = tone();
    let done = AtomicBool::new(false);
    let run = std::thread::scope(|s| {
        s.spawn(|| {
            std::thread::sleep(Duration::from_secs(2));
            while !done.load(Ordering::Acquire) {
                unsafe {
                    let _ = PlaySoundW(
                        PCWSTR(tone.as_ptr().cast()),
                        None,
                        SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
                    );
                }
                pattern.flash(true);
                std::thread::sleep(LIT);
                pattern.flash(false);
                std::thread::sleep(EVERY - LIT);
            }
        });
        let run = recording::record(exe, &config, dir, "desktop", SECONDS);
        done.store(true, Ordering::Release);
        run
    });
    unsafe {
        let _ = PlaySoundW(PCWSTR::null(), None, SND_FLAGS(0));
    }
    drop(pattern);
    let run = match run {
        Ok(run) => run,
        Err(e) => return Status::Failed(e),
    };
    let field = |key| json_field(&run.json, key).unwrap_or_default();
    if field("error") != "null" || field("file") == "null" {
        return Status::Failed(run.json);
    }
    let file = PathBuf::from(unescape(field("file").trim_matches('"')));
    match measure(&file) {
        Ok((true, detail)) => {
            let _ = std::fs::remove_file(&file);
            Status::Passed(detail)
        }
        Ok((false, detail)) | Err(detail) => Status::Failed(format!("{detail}\nkept {}", file.display())),
    }
}

/// Whether every flash has its tone within the budget, and the numbers.
fn measure(file: &Path) -> Result<(bool, String), String> {
    let mut flashes = Vec::new();
    let mut lit = false;
    decode::frames(file, |f| {
        let (x, y) = pattern::flash_center();
        let (r, g, b) = f.pixel(x, y);
        let now = (u32::from(r) + u32::from(g) + u32::from(b)) / 3 > 128;
        if now && !lit {
            flashes.push(f.time as f64 / 10_000.0);
        }
        lit = now;
    })
    .map_err(|e| format!("video decode failed: {e}"))?;
    let sound = decode::sound(file).map_err(|e| format!("the recording has no readable audio: {e}"))?;
    let mut tones = Vec::new();
    let mut last_loud: Option<usize> = None;
    for (i, &s) in sound.samples.iter().enumerate() {
        if s.unsigned_abs() < LOUD.unsigned_abs() {
            continue;
        }
        if last_loud.is_none_or(|l| i - l > sound.rate as usize / 2) {
            tones.push(sound.start as f64 / 10_000.0 + i as f64 * 1000.0 / f64::from(sound.rate));
        }
        last_loud = Some(i);
    }
    let offsets: Vec<f64> = flashes
        .iter()
        .filter_map(|&f| {
            tones
                .iter()
                .map(|&t| t - f)
                .filter(|d| d.abs() <= PAIR_MS)
                .min_by(|a, b| a.abs().total_cmp(&b.abs()))
        })
        .collect();
    let expected = ((f64::from(SECONDS) - 3.0) / EVERY.as_secs_f64()) as usize;
    let worst = offsets.iter().fold(0.0f64, |w, d| w.max(d.abs()));
    let mean = offsets.iter().sum::<f64>() / offsets.len().max(1) as f64;
    let first = offsets.first().copied().unwrap_or(0.0);
    let last = offsets.last().copied().unwrap_or(0.0);
    let detail = format!(
        "{} flashes, {} tones, {} paired; audio minus video: first {first:.0} ms, last {last:.0} ms, mean {mean:.0} ms, worst {worst:.0} ms (limit {LIMIT_MS:.0})",
        flashes.len(),
        tones.len(),
        offsets.len(),
    );
    let mut failures = Vec::new();
    if flashes.len() < expected {
        failures.push(format!("expected at least {expected} flashes in the video"));
    }
    if offsets.len() + 1 < flashes.len() {
        failures.push("flashes without a tone: is the system volume muted?".to_string());
    }
    if worst > LIMIT_MS {
        failures.push("sound and picture are further apart than the budget".to_string());
    }
    if failures.is_empty() {
        Ok((true, detail))
    } else {
        Ok((false, format!("{}\n{detail}", failures.join("; "))))
    }
}

/// An 80 ms 1 kHz tone as a WAV file in memory.
fn tone() -> Vec<u8> {
    const RATE: u32 = 48_000;
    let data: Vec<u8> = (0..RATE * 80 / 1000)
        .flat_map(|i| {
            let phase = f64::from(i) * 1000.0 * std::f64::consts::TAU / f64::from(RATE);
            ((phase.sin() * 16_000.0) as i16).to_le_bytes()
        })
        .collect();
    let mut wav = Vec::with_capacity(44 + data.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&(36 + data.len() as u32).to_le_bytes());
    wav.extend_from_slice(b"WAVEfmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes());
    wav.extend_from_slice(&RATE.to_le_bytes());
    wav.extend_from_slice(&(RATE * 2).to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes());
    wav.extend_from_slice(&16u16.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&(data.len() as u32).to_le_bytes());
    wav.extend_from_slice(&data);
    wav
}
