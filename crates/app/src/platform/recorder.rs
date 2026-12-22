//! The video thread: capture, convert and encode at a fixed frame rate until stopped.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Once};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use recwren_core::audio_mix::{Mixer, RATE, frame_at};
use recwren_core::disk;
use recwren_core::encode_params::{Quality, bitrate, output_size, quality_level};
use recwren_core::geometry::{Rect, Size, letterbox, place_visible};
use windows::Graphics::Capture::GraphicsCaptureItem;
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

use super::audio::{self, Audio};
use super::capture::Capture;
use super::d3d::{self, Gpu};
use super::encode::Encoder;
use super::input::{self, Hooks};
use super::monitor::Monitor;
use super::output;
use super::overlay::{self, Overlay, Planes, Prepared};
use super::signals::Signals;
use super::video::{self, Converter};
use super::window::{Seen, Window};

/// What to record: a fixed area of one monitor (desktop, region) or a window that may move.
pub enum Target {
    /// Virtual-desktop coordinates, inside the request's monitor.
    Area(Rect),
    Window(Window),
}

pub struct Request {
    pub monitor: Monitor,
    pub target: Target,
    pub fps: u32,
    pub quality: Quality,
    pub dir: PathBuf,
    pub label: String,
    pub max_duration: Option<Duration>,
    pub system_audio: bool,
    pub microphone: bool,
    pub requested_at: Instant,
    pub overlay: overlay::Options,
    /// Shown for a second when recording starts.
    pub start_tip: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum End {
    #[default]
    Stopped,
    Duration,
    DiskLow,
    WindowClosed,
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
    /// Set when the user can act on the error; the tray explains it in the display language.
    pub problem: Option<Problem>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Problem {
    Busy,
    FolderUnwritable,
    DiskFull,
    WindowGone,
    TooShort,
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
    planes: Option<Planes>,
}

/// The monitor being captured; replaced when a recorded window moves to another monitor.
struct Source {
    monitor: Monitor,
    capture: Capture,
    converter: Converter,
}

impl Source {
    fn open(gpu: &Gpu, monitor: Monitor, item: &GraphicsCaptureItem, output: Size, fps: u32) -> Result<Source, String> {
        let capture = Capture::start(gpu, item).map_err(fail("screen capture"))?;
        let converter = Converter::new(gpu, capture.size, output, fps).map_err(fail("video processor"))?;
        Ok(Source {
            monitor,
            capture,
            converter,
        })
    }

    /// Crop on the monitor and destination in the frame for `bounds`, or None when none of it is on
    /// this monitor.
    fn place(&self, bounds: Rect, output: Size) -> Option<(Rect, Rect)> {
        let m = self.monitor.rect;
        let captured = Rect::new(0, 0, self.capture.size.width as i32, self.capture.size.height as i32);
        let crop = bounds.intersect(m).offset(-m.left, -m.top).intersect(captured);
        if crop.width() < 1 || crop.height() < 1 {
            return None;
        }
        let dest = place_visible(bounds, crop.offset(m.left, m.top), letterbox(bounds.size(), output));
        Some((crop, dest))
    }
}

enum View {
    Closed,
    Blank,
    Show { bounds: Rect, monitor: Monitor },
}

fn view(request: &Request) -> View {
    match &request.target {
        Target::Area(area) => View::Show {
            bounds: area.intersect(request.monitor.rect),
            monitor: request.monitor,
        },
        Target::Window(window) => match window.look() {
            Seen::Closed => View::Closed,
            Seen::Minimized => View::Blank,
            Seen::Shown { bounds, monitor } => View::Show { bounds, monitor },
        },
    }
}

fn record(request: &Request, stop: &AtomicBool, out: &mut Outcome) -> Result<(), String> {
    let mut refuse = |problem, error: String| {
        out.problem = Some(problem);
        error
    };
    let _lock = Lock::acquire().ok_or_else(|| refuse(Problem::Busy, "another recording is in progress".into()))?;
    std::fs::create_dir_all(&request.dir).map_err(|e| {
        refuse(
            Problem::FolderUnwritable,
            format!("cannot create {}: {e}", request.dir.display()),
        )
    })?;
    if output::free_space(&request.dir).is_some_and(|free| free < disk::MIN_FREE_TO_START) {
        return Err(refuse(
            Problem::DiskFull,
            "less than 1 GB is free on the output drive".into(),
        ));
    }
    let View::Show { bounds, monitor } = view(request) else {
        return Err(refuse(Problem::WindowGone, "the window is minimized or closed".into()));
    };
    if bounds.width() < 2 || bounds.height() < 2 {
        return Err("the area to record is empty".into());
    }
    let options = &request.overlay;
    let wants_overlay = options.keys || options.clicks || matches!(request.target, Target::Window(_));
    let _hooks = Hooks::start(options.keys, options.clicks);
    let mut sound = Audio::start(request.system_audio, request.microphone).map(Sound::new);
    // The capture item does not need the device; making both at once shortens the start.
    let handle = monitor.handle.0 as isize;
    let item = std::thread::spawn(move || Capture::item(HMONITOR(handle as _)));
    let gpu = d3d::device_for_monitor(monitor.handle).map_err(fail("graphics device"))?;
    out.adapter = gpu.adapter.clone();
    let item = item
        .join()
        .map_err(|_| "the capture thread crashed".to_string())?
        .map_err(fail("screen capture"))?;
    let size = output_size(bounds.size(), request.quality);
    (out.width, out.height) = (size.width, size.height);
    let mut source = Source::open(&gpu, monitor, &item, size, request.fps)?;
    let mut slots = (0..3)
        .map(|_| {
            let texture = video::nv12_texture(&gpu, size)?;
            let view = source.converter.output_view(&texture)?;
            Ok(Slot {
                texture,
                view,
                free: Arc::new(AtomicBool::new(true)),
                planes: None,
            })
        })
        .collect::<windows::core::Result<Vec<_>>>()
        .map_err(fail("video buffers"))?;
    let (part, file) = output::new_file(&request.dir, &request.label).map_err(|e| {
        out.problem = Some(Problem::FolderUnwritable);
        format!("cannot create the video file: {e}")
    })?;
    let encoder = match Encoder::new(
        &gpu,
        &part,
        size,
        request.fps,
        bitrate(size, request.fps, request.quality),
        quality_level(request.quality),
        sound.is_some(),
    ) {
        Ok(encoder) => encoder,
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            return Err(fail("encoder")(e));
        }
    };
    out.encoder = encoder.info.name.clone();
    out.hardware = encoder.info.hardware;
    let looped = encode_loop(
        request,
        stop,
        out,
        &gpu,
        &mut source,
        &mut slots,
        &encoder,
        size,
        wants_overlay,
        sound.as_mut(),
    );
    let looped = looped.and_then(|()| sound.map_or(Ok(()), |s| s.finish(&encoder, out.duration_ms)));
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

/// The target in this frame.
enum Frame {
    /// The recorded window was closed.
    Closed,
    /// None of the target is visible, so the frame is blank.
    Blank,
    Shown(Placement),
}

/// Follows the target for this frame: switches monitors and updates the crop.
fn follow(request: &Request, gpu: &Gpu, source: &mut Source, slots: &mut [Slot], size: Size) -> Result<Frame, String> {
    let (bounds, monitor) = match view(request) {
        View::Closed => return Ok(Frame::Closed),
        View::Blank => return Ok(Frame::Blank),
        View::Show { bounds, monitor } => (bounds, monitor),
    };
    if monitor.handle != source.monitor.handle {
        let item = Capture::item(monitor.handle).map_err(fail("screen capture"))?;
        *source = Source::open(gpu, monitor, &item, size, request.fps)?;
        for slot in slots.iter_mut() {
            slot.view = source
                .converter
                .output_view(&slot.texture)
                .map_err(fail("video buffers"))?;
        }
    }
    Ok(match source.place(bounds, size) {
        Some((crop, dest)) => {
            source.converter.set_rects(crop, dest);
            Frame::Shown(Placement {
                monitor: source.monitor.rect,
                crop,
                dest,
            })
        }
        None => Frame::Blank,
    })
}

/// Where this frame's picture comes from and lands, to place clicks in the frame.
#[derive(Clone, Copy)]
struct Placement {
    monitor: Rect,
    crop: Rect,
    dest: Rect,
}

impl Placement {
    /// The recorded part of the screen in virtual-desktop pixels.
    fn area(self) -> Rect {
        self.crop.offset(self.monitor.left, self.monitor.top)
    }

    fn to_frame(self, x: i32, y: i32) -> Option<(f32, f32)> {
        let (x, y) = (x - self.monitor.left, y - self.monitor.top);
        let c = self.crop;
        if x < c.left || x >= c.right || y < c.top || y >= c.bottom {
            return None;
        }
        let d = self.dest;
        Some((
            d.left as f32 + (x - c.left) as f32 * d.width() as f32 / c.width() as f32,
            d.top as f32 + (y - c.top) as f32 * d.height() as f32 / c.height() as f32,
        ))
    }
}

fn start_overlay(
    request: &Request,
    gpu: &Gpu,
    slots: &mut [Slot],
    size: Size,
    start: Instant,
    prepared: JoinHandle<Option<Prepared>>,
) -> Option<Overlay> {
    let prepared = prepared.join().ok()??;
    let overlay = Overlay::new(gpu, prepared, request.overlay.clone(), size, start).ok()?;
    for slot in slots.iter_mut() {
        slot.planes = Some(overlay::planes(gpu, &slot.texture).ok()?);
    }
    Some(overlay)
}

#[allow(clippy::too_many_arguments)]
fn encode_loop(
    request: &Request,
    stop: &AtomicBool,
    out: &mut Outcome,
    gpu: &Gpu,
    source: &mut Source,
    slots: &mut [Slot],
    encoder: &Encoder,
    size: Size,
    wants_overlay: bool,
    mut sound: Option<&mut Sound>,
) -> Result<(), String> {
    let timer = Timer::new()?;
    let fps = u64::from(request.fps);
    let time_of = |tick: u64| (tick * 10_000_000 / fps) as i64;
    let waiting = Instant::now();
    while !source
        .capture
        .copy_latest(gpu, &source.converter.source)
        .map_err(fail("screen capture"))?
    {
        if stop.load(Ordering::Acquire) {
            out.problem = Some(Problem::TooShort);
            return Err("stopped before the first frame arrived".into());
        }
        if waiting.elapsed() > Duration::from_secs(5) {
            return Err("no screen frames arrived within 5 seconds".into());
        }
        timer.sleep(Duration::from_millis(2));
    }
    out.first_frame_ms = request.requested_at.elapsed().as_millis() as u64;
    let start = Instant::now();
    if let Some(sound) = &mut sound {
        sound.begin();
    }
    // Preparing the overlay competes with starting the capture and the encoder, so it waits for the
    // first frame and never blocks the loop.
    let mut preparing = wants_overlay.then(|| std::thread::spawn(overlay::prepare));
    let mut last_disk_check = start;
    let mut tick = 0;
    let mut overlay = None;
    let mut signals: Option<Signals> = None;
    loop {
        if preparing.as_ref().is_some_and(JoinHandle::is_finished)
            && let Some(prepared) = preparing.take()
        {
            overlay = start_overlay(request, gpu, slots, size, start, prepared);
        }
        // Ticks the loop missed because it was late are dropped frames.
        let due = start.elapsed().as_nanos() as u64 * fps / 1_000_000_000;
        if due > tick {
            out.dropped += due - tick;
            tick = due;
        }
        let placement = match follow(request, gpu, source, slots, size)? {
            Frame::Closed => {
                out.end = End::WindowClosed;
                return Ok(());
            }
            Frame::Blank => None,
            Frame::Shown(placement) => Some(placement),
        };
        let blank = placement.is_none();
        match (&mut signals, placement) {
            (Some(signals), placement) => signals.follow(placement.map(Placement::area)),
            (None, Some(placement)) => {
                signals = Signals::show(
                    placement.area(),
                    source.capture.border_hidden,
                    request.start_tip.clone(),
                );
            }
            (None, None) => {}
        }
        if tick > 0 {
            source
                .capture
                .copy_latest(gpu, &source.converter.source)
                .map_err(fail("screen capture"))?;
        }
        match slots.iter().find(|s| s.free.load(Ordering::Acquire)) {
            Some(slot) => {
                source
                    .converter
                    .convert(&slot.view, blank)
                    .map_err(fail("video processor"))?;
                if let (Some(overlay), Some(planes)) = (overlay.as_mut(), slot.planes.as_ref()) {
                    let now = Instant::now();
                    input::drain(now, |event| {
                        overlay.event(event, |x, y| placement.and_then(|p| p.to_frame(x, y)))
                    });
                    let _ = overlay.draw(gpu, planes, now, blank);
                }
                let time = time_of(tick);
                encoder
                    .write(&slot.texture, time, time_of(tick + 1) - time, &slot.free)
                    .map_err(fail("encoder"))?;
                out.frames += 1;
                if let Some(sound) = &mut sound {
                    sound.pump(encoder)?;
                }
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

/// Sound waits this long for late packets before it is mixed and encoded.
const AUDIO_LATENCY_HNS: i64 = 2_000_000;

/// Audio on the recording clock, whose zero is the first video frame.
struct Sound {
    audio: Audio,
    mixer: Mixer,
    start_hns: Option<i64>,
}

impl Sound {
    fn new(audio: Audio) -> Sound {
        Sound {
            audio,
            mixer: Mixer::new(audio::SOURCES),
            start_hns: None,
        }
    }

    fn begin(&mut self) {
        self.start_hns = Some(audio::now_hns());
    }

    fn feed(&mut self, start: i64) {
        for packet in self.audio.packets.try_iter() {
            self.mixer.add(
                packet.source,
                frame_at(packet.hns - start),
                packet.restart,
                &packet.samples,
            );
        }
    }

    fn write(&mut self, encoder: &Encoder, until: u64) -> Result<(), String> {
        let from = self.mixer.position();
        let pcm = self.mixer.take(until);
        let at = |frame: u64| (frame * 10_000_000 / u64::from(RATE)) as i64;
        let end = at(until.max(from));
        encoder
            .write_audio(&pcm, at(from), end - at(from))
            .map_err(fail("audio encoder"))
    }

    fn pump(&mut self, encoder: &Encoder) -> Result<(), String> {
        let Some(start) = self.start_hns else { return Ok(()) };
        self.feed(start);
        let until = frame_at(audio::now_hns() - start - AUDIO_LATENCY_HNS).max(0) as u64;
        self.write(encoder, until)
    }

    /// Encodes the rest of the sound up to the end of the video.
    fn finish(mut self, encoder: &Encoder, duration_ms: u64) -> Result<(), String> {
        self.audio.stop();
        let Some(start) = self.start_hns else { return Ok(()) };
        self.feed(start);
        self.write(encoder, duration_ms * u64::from(RATE) / 1000)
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
