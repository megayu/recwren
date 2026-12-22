//! The video thread: capture, convert and encode at a fixed frame rate until stopped.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use recwren_core::disk;
use recwren_core::encode_params::{Quality, bitrate, output_size, quality_level};
use recwren_core::geometry::{Rect, letterbox};
use windows::Win32::Foundation::{CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE};
use windows::Win32::Graphics::Direct3D11::{ID3D11Texture2D, ID3D11VideoProcessorOutputView};
use windows::Win32::Graphics::Gdi::HMONITOR;
use windows::Win32::Media::MediaFoundation::{MF_VERSION, MFSTARTUP_LITE, MFStartup};
use windows::Win32::System::Threading::{
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateMutexW, CreateWaitableTimerExW, INFINITE, SetWaitableTimer,
    TIMER_ALL_ACCESS, WaitForSingleObject,
};
use windows::Win32::System::WinRT::{RO_INIT_MULTITHREADED, RoInitialize, RoUninitialize};
use windows::core::w;

use super::capture::Capture;
use super::d3d::{self, Gpu};
use super::encode::Encoder;
use super::monitor::Monitor;
use super::output;
use super::video::{self, Converter};

pub struct Request {
    pub monitor: Monitor,
    /// Virtual-desktop coordinates, inside `monitor`.
    pub area: Rect,
    pub fps: u32,
    pub quality: Quality,
    pub dir: PathBuf,
    pub label: String,
    pub max_duration: Option<Duration>,
    pub requested_at: Instant,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum End {
    #[default]
    Stopped,
    Duration,
    DiskLow,
    Failed,
}

#[derive(Debug, Default)]
pub struct Outcome {
    pub file: Option<PathBuf>,
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub frames: u64,
    pub dropped: u64,
    pub duration_ms: u64,
    pub bytes: u64,
    pub first_frame_ms: u64,
    pub encoder: String,
    pub hardware: bool,
    pub adapter: String,
    pub end: End,
    pub error: Option<String>,
}

pub struct Recording {
    stop: Arc<AtomicBool>,
    thread: JoinHandle<Outcome>,
}

/// Starts recording on a new thread; `on_end` runs on that thread once the file is closed.
pub fn start(request: Request, on_end: impl FnOnce() + Send + 'static) -> Recording {
    let stop = Arc::new(AtomicBool::new(false));
    let flag = stop.clone();
    let thread = std::thread::spawn(move || {
        let outcome = run(&request, &flag);
        on_end();
        outcome
    });
    Recording { stop, thread }
}

impl Recording {
    /// Stops and waits until the file is saved.
    pub fn stop(self) -> Outcome {
        self.stop.store(true, Ordering::Release);
        self.wait()
    }

    pub fn wait(self) -> Outcome {
        self.thread.join().unwrap_or_else(|_| Outcome {
            end: End::Failed,
            error: Some("the recording thread crashed".into()),
            ..Default::default()
        })
    }
}

fn run(request: &Request, stop: &AtomicBool) -> Outcome {
    let mut out = Outcome {
        fps: request.fps,
        ..Default::default()
    };
    unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    }
    // Media Foundation is started once and never shut down: MFShutdown after a recording made the
    // process crash moments later with the NVIDIA H.264 encoder.
    static MF_STARTED: Once = Once::new();
    MF_STARTED.call_once(|| unsafe {
        let _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
    });
    if let Err(e) = record(request, stop, &mut out) {
        out.end = End::Failed;
        out.error = Some(e);
    }
    unsafe {
        RoUninitialize();
    }
    out
}

fn fail(what: &'static str) -> impl Fn(windows::core::Error) -> String {
    move |e| format!("{what}: {}", e.message())
}

struct Slot {
    texture: ID3D11Texture2D,
    view: ID3D11VideoProcessorOutputView,
    free: Arc<AtomicBool>,
}

fn record(request: &Request, stop: &AtomicBool, out: &mut Outcome) -> Result<(), String> {
    let _lock = Lock::acquire().ok_or("another recording is in progress")?;
    std::fs::create_dir_all(&request.dir).map_err(|e| format!("cannot create {}: {e}", request.dir.display()))?;
    if output::free_space(&request.dir).is_some_and(|free| free < disk::MIN_FREE_TO_START) {
        return Err("less than 1 GB is free on the output drive".into());
    }
    // The capture item does not need the device; making both at once shortens the start.
    let monitor = request.monitor.handle.0 as isize;
    let item = std::thread::spawn(move || Capture::item(HMONITOR(monitor as _)));
    let gpu = d3d::device_for_monitor(request.monitor.handle).map_err(fail("graphics device"))?;
    out.adapter = gpu.adapter.clone();
    let item = item
        .join()
        .map_err(|_| "the capture thread crashed".to_string())?
        .map_err(fail("screen capture"))?;
    let capture = Capture::start(&gpu, &item).map_err(fail("screen capture"))?;
    let (m, a) = (request.monitor.rect, request.area);
    let crop = Rect::new(
        (a.left - m.left).max(0),
        (a.top - m.top).max(0),
        (a.right - m.left).min(capture.size.width as i32),
        (a.bottom - m.top).min(capture.size.height as i32),
    );
    if crop.width() < 2 || crop.height() < 2 {
        return Err("the area to record is empty".into());
    }
    let size = output_size(crop.size(), request.quality);
    (out.width, out.height) = (size.width, size.height);
    let converter = Converter::new(
        &gpu,
        capture.size,
        size,
        request.fps,
        crop,
        letterbox(crop.size(), size),
    )
    .map_err(fail("video processor"))?;
    let slots = (0..3)
        .map(|_| {
            let texture = video::nv12_texture(&gpu, size)?;
            let view = converter.output_view(&texture)?;
            Ok(Slot {
                texture,
                view,
                free: Arc::new(AtomicBool::new(true)),
            })
        })
        .collect::<windows::core::Result<Vec<_>>>()
        .map_err(fail("video buffers"))?;
    let (part, file) =
        output::new_file(&request.dir, &request.label).map_err(|e| format!("cannot create the video file: {e}"))?;
    let encoder = match Encoder::new(
        &gpu,
        &part,
        size,
        request.fps,
        bitrate(size, request.fps, request.quality),
        quality_level(request.quality),
    ) {
        Ok(encoder) => encoder,
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            return Err(fail("encoder")(e));
        }
    };
    out.encoder = encoder.info.name.clone();
    out.hardware = encoder.info.hardware;
    let looped = encode_loop(request, stop, out, &gpu, &capture, &converter, &slots, &encoder);
    if let Err(e) = encoder.finish() {
        let _ = std::fs::remove_file(&part);
        return Err(looped.err().unwrap_or_else(|| fail("saving the video")(e)));
    }
    std::fs::rename(&part, &file).map_err(|e| format!("cannot rename {}: {e}", part.display()))?;
    out.bytes = std::fs::metadata(&file).map(|m| m.len()).unwrap_or(0);
    out.file = Some(file);
    // A failure mid-recording still keeps what was recorded.
    looped
}

#[allow(clippy::too_many_arguments)]
fn encode_loop(
    request: &Request,
    stop: &AtomicBool,
    out: &mut Outcome,
    gpu: &Gpu,
    capture: &Capture,
    converter: &Converter,
    slots: &[Slot],
    encoder: &Encoder,
) -> Result<(), String> {
    let timer = Timer::new()?;
    let fps = u64::from(request.fps);
    let time_of = |tick: u64| (tick * 10_000_000 / fps) as i64;
    let waiting = Instant::now();
    while !capture
        .copy_latest(gpu, &converter.source)
        .map_err(fail("screen capture"))?
    {
        if stop.load(Ordering::Acquire) {
            return Err("stopped before the first frame arrived".into());
        }
        if waiting.elapsed() > Duration::from_secs(5) {
            return Err("no screen frames arrived within 5 seconds".into());
        }
        timer.sleep(Duration::from_millis(2));
    }
    out.first_frame_ms = request.requested_at.elapsed().as_millis() as u64;
    let start = Instant::now();
    let mut last_disk_check = start;
    let mut tick = 0;
    loop {
        // Ticks the loop missed because it was late are dropped frames.
        let due = start.elapsed().as_nanos() as u64 * fps / 1_000_000_000;
        if due > tick {
            out.dropped += due - tick;
            tick = due;
        }
        if tick > 0 {
            capture
                .copy_latest(gpu, &converter.source)
                .map_err(fail("screen capture"))?;
        }
        match slots.iter().find(|s| s.free.load(Ordering::Acquire)) {
            Some(slot) => {
                converter.convert(&slot.view).map_err(fail("video processor"))?;
                let time = time_of(tick);
                encoder
                    .write(&slot.texture, time, time_of(tick + 1) - time, &slot.free)
                    .map_err(fail("encoder"))?;
                out.frames += 1;
            }
            // The encoder still holds every buffer: drop this frame instead of queueing more.
            None => out.dropped += 1,
        }
        tick += 1;
        out.duration_ms = tick * 1000 / fps;
        if stop.load(Ordering::Acquire) {
            out.end = End::Stopped;
            return Ok(());
        }
        if request
            .max_duration
            .is_some_and(|d| Duration::from_millis(out.duration_ms) >= d)
        {
            out.end = End::Duration;
            return Ok(());
        }
        if last_disk_check.elapsed() >= Duration::from_secs(1) {
            last_disk_check = Instant::now();
            if output::free_space(&request.dir).is_some_and(|free| free < disk::MIN_FREE_WHILE_RECORDING) {
                out.end = End::DiskLow;
                return Ok(());
            }
        }
        timer.sleep_until(start + Duration::from_nanos(tick * 1_000_000_000 / fps));
    }
}

struct Timer(HANDLE);

impl Timer {
    fn new() -> Result<Timer, String> {
        let access = TIMER_ALL_ACCESS.0;
        unsafe {
            CreateWaitableTimerExW(None, None, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, access)
                .or_else(|_| CreateWaitableTimerExW(None, None, 0, access))
                .map(Timer)
                .map_err(fail("timer"))
        }
    }

    fn sleep(&self, duration: Duration) {
        if duration.is_zero() {
            return;
        }
        let due = -((duration.as_nanos() / 100).max(1) as i64);
        unsafe {
            if SetWaitableTimer(self.0, &due, 0, None, None, false).is_ok() {
                WaitForSingleObject(self.0, INFINITE);
            }
        }
    }

    fn sleep_until(&self, deadline: Instant) {
        self.sleep(deadline.saturating_duration_since(Instant::now()));
    }
}

impl Drop for Timer {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

/// Only one recording at a time across the tray program and CLI runs.
struct Lock(HANDLE);

impl Lock {
    fn acquire() -> Option<Lock> {
        unsafe {
            let handle = CreateMutexW(None, false, w!(r"Local\Recwren.Recording")).ok()?;
            if GetLastError() == ERROR_ALREADY_EXISTS {
                let _ = CloseHandle(handle);
                return None;
            }
            Some(Lock(handle))
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}
