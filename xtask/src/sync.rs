//! Budget 18: sound stays in sync with the picture. The test pattern flashes while a tone plays; in
//! the recording every flash must have its tone within the budget.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CLSCTX_ALL, COINIT_MULTITHREADED, CoCreateInstance, CoInitializeEx};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;

use crate::Status;
use crate::decode;
use crate::pattern::{self, Pattern};
use crate::recording::{self, json_field, unescape};

const FPS: u32 = 30;
const EVERY: Duration = Duration::from_millis(1500);
const LIT: Duration = Duration::from_millis(100);
const LIMIT_MS: f64 = 100.0;
const PAIR_MS: f64 = 500.0;
const LOUD: i16 = 4000;
/// Budget 10: from the end of recording to the saved file.
const SAVE_LIMIT_MS: u64 = 1000;

/// With `microphone`, the microphone is mixed in as budget 18 asks; it hears the tones from the speakers.
pub fn check(exe: &Path, dir: &Path, seconds: u32, microphone: bool) -> Status {
    if unsafe { waveOutGetNumDevs() } == 0 {
        return Status::Skipped("no audio output device".into());
    }
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let monitor = recording::primary_monitor();
    let config = dir.join("recwren.ini");
    let ini = format!(
        "[capture]\ndesktop_taskbar=1\nsystem_audio=1\nmicrophone={}\n\n[output]\nfps={FPS}\ndir={}\n",
        u8::from(microphone),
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
    let done = AtomicBool::new(false);
    let (run, pulses) = std::thread::scope(|s| {
        let pulses = s.spawn(|| -> Result<(), String> {
            let speaker = Speaker::open().map_err(|e| format!("cannot play a tone: {e}"))?;
            std::thread::sleep(Duration::from_secs(2));
            while !done.load(Ordering::Acquire) {
                let wait = speaker.beep().map_err(|e| format!("cannot play a tone: {e}"))?;
                std::thread::sleep(wait);
                pattern.flash(true);
                std::thread::sleep(LIT);
                pattern.flash(false);
                std::thread::sleep(EVERY - LIT - wait);
            }
            Ok(())
        });
        let run = recording::record(exe, &config, dir, "desktop", seconds);
        done.store(true, Ordering::Release);
        (run, pulses.join().unwrap_or(Ok(())))
    });
    drop(pattern);
    let run = match run.and_then(|run| pulses.map(|()| run)) {
        Ok(run) => run,
        Err(e) => return Status::Failed(e),
    };
    let field = |key| json_field(&run.json, key).unwrap_or_default();
    if field("error") != "null" || field("file") == "null" {
        return Status::Failed(run.json);
    }
    let file = PathBuf::from(unescape(field("file").trim_matches('"')));
    let number = |key| field(key).parse::<u64>().unwrap_or(0);
    let save_ms = (run.wall.as_millis() as u64).saturating_sub(number("duration_ms") + number("first_frame_ms"));
    let writes = run.write_check(number("bytes"));
    let extra = format!(
        "\n{seconds} s, microphone {microphone}; saved {save_ms} ms after the end (limit {SAVE_LIMIT_MS} ms); {}; peak private {} MB",
        writes.as_ref().unwrap_or_else(|e| e),
        run.peak_private / 1024 / 1024
    );
    let result = measure(&file, seconds).map(|(ok, detail)| {
        let ok = ok && save_ms <= SAVE_LIMIT_MS && writes.is_ok();
        (ok, detail + &extra)
    });
    match result {
        Ok((true, detail)) => {
            let _ = std::fs::remove_file(&file);
            Status::Passed(detail)
        }
        Ok((false, detail)) | Err(detail) => Status::Failed(format!("{detail}\nkept {}", file.display())),
    }
}

/// Whether every flash has its tone within the budget, and the numbers.
fn measure(file: &Path, seconds: u32) -> Result<(bool, String), String> {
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
    let expected = ((f64::from(seconds) - 3.0) / EVERY.as_secs_f64()) as usize;
    let worst = offsets.iter().fold(0.0f64, |w, d| w.max(d.abs()));
    let mean = offsets.iter().sum::<f64>() / offsets.len().max(1) as f64;
    let first = offsets.first().copied().unwrap_or(0.0);
    let last = offsets.last().copied().unwrap_or(0.0);
    let detail = format!(
        "{} flashes, {} tones, {} paired; audio minus video: first {first:.0} ms, last {last:.0} ms, mean {mean:.0} ms, worst {worst:.0} ms (limit {LIMIT_MS:.0})
all: {:?}",
        flashes.len(),
        tones.len(),
        offsets.len(),
        offsets.iter().map(|d| d.round() as i32).collect::<Vec<_>>(),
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

const RATE: u32 = 48_000;
const TONE_FRAMES: u32 = RATE * 80 / 1000;

/// A shared-mode stream on the default output whose queue length tells when a tone reaches the mix.
struct Speaker {
    client: IAudioClient,
    render: IAudioRenderClient,
}

impl Speaker {
    fn open() -> windows::core::Result<Speaker> {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
            let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
            let format = WAVEFORMATEX {
                wFormatTag: 3,
                nChannels: 2,
                nSamplesPerSec: RATE,
                nAvgBytesPerSec: RATE * 8,
                nBlockAlign: 8,
                wBitsPerSample: 32,
                cbSize: 0,
            };
            let flags = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
            client.Initialize(AUDCLNT_SHAREMODE_SHARED, flags, 2_000_000, 0, &format, None)?;
            let render: IAudioRenderClient = client.GetService()?;
            client.Start()?;
            Ok(Speaker { client, render })
        }
    }

    /// Queues an 80 ms 1 kHz tone and returns how long until the audio engine mixes it.
    fn beep(&self) -> windows::core::Result<Duration> {
        unsafe {
            let queued = self.client.GetCurrentPadding()?;
            let frames = TONE_FRAMES.min(self.client.GetBufferSize()? - queued);
            let data = self.render.GetBuffer(frames)?.cast::<f32>();
            for i in 0..frames as usize {
                let phase = i as f64 * 1000.0 * std::f64::consts::TAU / f64::from(RATE);
                let value = (phase.sin() * 0.5) as f32;
                *data.add(2 * i) = value;
                *data.add(2 * i + 1) = value;
            }
            self.render.ReleaseBuffer(frames, 0)?;
            Ok(Duration::from_nanos(
                u64::from(queued) * 1_000_000_000 / u64::from(RATE),
            ))
        }
    }
}
