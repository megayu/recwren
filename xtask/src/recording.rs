//! V3: record a test pattern with the release exe, decode the MP4 and check content, timing and resources.

use std::io::Read;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{FILETIME, HANDLE, HWND, POINT, RECT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
use windows::Win32::System::Threading::{GetProcessIoCounters, GetProcessTimes, IO_COUNTERS};
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, VIRTUAL_KEY, VK_A, VK_CONTROL,
    VK_ESCAPE, VK_MENU, VK_RETURN, VK_W, keybd_event, mouse_event,
};
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, MoveWindow, SW_MINIMIZE, SW_RESTORE, SetCursorPos, SetForegroundWindow, ShowWindow,
};

use windows::core::w;

use crate::Status;
use crate::decode;
use crate::pattern::{self, BITS, PATCHES, Pattern};

const SECONDS: u32 = 10;
const FPS: u32 = 30;
const PRIVATE_LIMIT: u64 = 80 * 1024 * 1024;
const COLOR_TOLERANCE: i32 = 24;
/// Budget 21: bytes written may exceed the file by 1%.
const WRITE_OVERHEAD_PERCENT: u64 = 1;

/// Prints "<peak private working set> <peak dedicated GPU memory>" of a process while it runs, sampled
/// about once a second; the GPU value is 0 when the counters do not exist.
const RESOURCE_PROBE: &str = r#"param([int]$ProcId)
$memory = 0
$gpu = 0
$paths = "\Process V2(recwren:$ProcId)\Working Set - Private", "\GPU Process Memory(pid_$($ProcId)_*)\Dedicated Usage"
while (Get-Process -Id $ProcId -ErrorAction SilentlyContinue) {
    $samples = (Get-Counter $paths -ErrorAction SilentlyContinue).CounterSamples
    $m = ($samples | Where-Object Path -like "*working set - private" | Measure-Object CookedValue -Sum).Sum
    $g = ($samples | Where-Object Path -like "*dedicated usage" | Measure-Object CookedValue -Sum).Sum
    $memory = [Math]::Max($memory, [double]$m)
    $gpu = [Math]::Max($gpu, [double]$g)
}
"$([int64]$memory) $([int64]$gpu)"
"#;

pub(crate) struct Run {
    pub json: String,
    pub peak_private: u64,
    cpu: Duration,
    pub wall: Duration,
    gpu_dedicated: Option<u64>,
    /// Bytes the process wrote, not counting the JSON it printed.
    pub written: u64,
}

impl Run {
    /// Budget 21, given the size of the saved file.
    pub fn write_check(&self, file_bytes: u64) -> Result<String, String> {
        let detail = format!(
            "wrote {} KB for a {} KB file (limit +{WRITE_OVERHEAD_PERCENT}%)",
            self.written / 1024,
            file_bytes / 1024
        );
        if self.written * 100 <= file_bytes * (100 + WRITE_OVERHEAD_PERCENT) {
            Ok(detail)
        } else {
            Err(detail)
        }
    }
}

/// Budgets 11, 15, 20 and 21 on the primary monitor. `small` scales it down to 1080p, so the barcode
/// is read at scaled positions.
pub fn check(exe: &Path, dir: &Path, quality: &str) -> Status {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let monitor = primary_monitor();
    let config = match write_config(dir, quality) {
        Ok(c) => c,
        Err(e) => return Status::Failed(e),
    };
    unsafe {
        let _ = SetCursorPos((monitor.left + monitor.right) / 2, (monitor.top + monitor.bottom) / 2);
    }
    let pattern = Pattern::show(monitor);
    std::thread::sleep(Duration::from_millis(500));
    let run = record(exe, &config, dir, "desktop", SECONDS);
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
    let monitor_size = (monitor.right - monitor.left, monitor.bottom - monitor.top);
    let scale = if quality == "small" {
        f64::min(
            1.0,
            f64::min(1920.0 / f64::from(monitor_size.0), 1080.0 / f64::from(monitor_size.1)),
        )
    } else {
        1.0
    };
    let size = (
        (f64::from(monitor_size.0) * scale) as u32 & !1,
        (f64::from(monitor_size.1) * scale) as u32 & !1,
    );
    let analysis = match analyze(&file, scale) {
        Ok(a) => a,
        Err(e) => return Status::Failed(format!("decode failed: {e}")),
    };
    let frames: u64 = field("frames").parse().unwrap_or(0);
    let writes = run.write_check(field("bytes").parse().unwrap_or(0));
    let dropped: u64 = field("dropped").parse().unwrap_or(0);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    let cpu_pct = run.cpu.as_secs_f64() / run.wall.as_secs_f64() / threads * 100.0;
    let gpu = run
        .gpu_dedicated
        .map_or("n/a".into(), |b| format!("{} MB", b / 1024 / 1024));
    let detail = format!(
        "{}x{} @{FPS} for {} ms, {} frames, {} dropped, {} KB, first frame {} ms,\nencoder {} (hardware {}), adapter {},\n\
         peak private {} MB, CPU {cpu_pct:.1}% of all cores, GPU dedicated {gpu},\n\
         decoded {} frames, {} unreadable, {} repeated, {} backwards, max colour error {}, {} with screen signals,\n{}",
        analysis.size.0,
        analysis.size.1,
        field("duration_ms"),
        frames,
        dropped,
        field("bytes").parse::<u64>().unwrap_or(0) / 1024,
        field("first_frame_ms"),
        field("encoder"),
        field("hardware"),
        field("adapter"),
        run.peak_private / 1024 / 1024,
        analysis.decoded,
        analysis.unreadable,
        analysis.repeated,
        analysis.backwards,
        analysis.max_color_error,
        analysis.signals,
        writes.as_ref().unwrap_or_else(|e| e),
    );
    let mut failures = Vec::new();
    if analysis.size != size {
        failures.push(format!("size {:?} differs from the expected {size:?}", analysis.size));
    }
    if u64::from(analysis.decoded) != frames {
        failures.push("decoded frame count differs from the reported one".into());
    }
    if analysis.unreadable * 100 > analysis.decoded || analysis.backwards > 0 {
        failures.push("frame counter barcode unreadable or going backwards".into());
    }
    if analysis.repeated * 20 > analysis.decoded {
        failures.push("more than 5% repeated frames: capture is stalling".into());
    }
    if analysis.max_color_error > COLOR_TOLERANCE {
        failures.push("colour patches are off: wrong colour conversion".into());
    }
    if analysis.signals > 0 {
        failures.push(format!(
            "the recording frame or start tip shows in the video, first at (frame, x, y, rgb) {:?}",
            analysis.first_signal
        ));
    }
    if dropped * 200 > frames + dropped {
        failures.push("more than 0.5% dropped frames (budget 15)".into());
    }
    if writes.is_err() {
        failures.push("more written to disk than the file (budget 21)".into());
    }
    if run.peak_private > PRIVATE_LIMIT {
        failures.push("peak private memory over 80 MB (budget 11)".into());
    }
    if failures.is_empty() {
        let _ = std::fs::remove_file(&file);
        Status::Passed(detail)
    } else {
        Status::Failed(format!("{}\n{detail}\nkept {}", failures.join("; "), file.display()))
    }
}

pub(crate) fn primary_monitor() -> RECT {
    unsafe {
        let handle = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(handle, &mut info);
        info.rcMonitor
    }
}

fn write_config(dir: &Path, quality: &str) -> Result<PathBuf, String> {
    let config = dir.join("recwren.ini");
    let ini = format!(
        "[capture]
desktop_taskbar=1

[output]
quality={quality}
fps={FPS}
dir={}
",
        dir.display()
    );
    std::fs::write(&config, ini).map_err(|e| e.to_string())?;
    Ok(config)
}

pub(crate) fn record(exe: &Path, config: &Path, dir: &Path, mode: &str, seconds: u32) -> Result<Run, String> {
    let started = Instant::now();
    let mut child = Command::new(exe)
        .args(["record", mode, "--seconds", &seconds.to_string(), "--json", "--config"])
        .arg(config)
        .stdout(Stdio::piped())
        .spawn()
        .map_err(|e| format!("cannot start recwren.exe: {e}"))?;
    let probe = dir.join("resource-probe.ps1");
    let sampler = std::fs::write(&probe, RESOURCE_PROBE).ok().and_then(|_| {
        Command::new("powershell")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&probe)
            .arg(child.id().to_string())
            .stdout(Stdio::piped())
            .spawn()
            .ok()
    });
    let handle = HANDLE(child.as_raw_handle());
    let deadline = started + Duration::from_secs(u64::from(seconds) + 30);
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() > deadline => {
                let _ = child.kill();
                return Err("recwren.exe did not finish in time".into());
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(e) => return Err(e.to_string()),
        }
    }
    let wall = started.elapsed();
    let (cpu, written) = unsafe {
        let (mut created, mut exited, mut kernel, mut user) = Default::default();
        let _ = GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user);
        let mut io = IO_COUNTERS::default();
        let _ = GetProcessIoCounters(handle, &mut io);
        (filetime(kernel) + filetime(user), io.WriteTransferCount)
    };
    let mut json = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut json);
    }
    let written = written.saturating_sub(json.len() as u64);
    let peaks: Vec<u64> = sampler
        .and_then(|p| p.wait_with_output().ok())
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .split_whitespace()
                .filter_map(|v| v.parse().ok())
                .collect()
        })
        .unwrap_or_default();
    let peak_private = peaks.first().copied().unwrap_or(0);
    let gpu_dedicated = peaks.get(1).copied().filter(|&b| b > 0);
    let _ = std::fs::remove_file(&probe);
    Ok(Run {
        json: json.trim().to_string(),
        peak_private,
        cpu,
        wall,
        gpu_dedicated,
        written,
    })
}

pub(crate) fn filetime(t: FILETIME) -> Duration {
    Duration::from_nanos(((u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)) * 100)
}

/// Frame index, position and colour of one pixel.
type Sample = (u32, i32, i32, (u8, u8, u8));

struct Analysis {
    size: (u32, u32),
    decoded: u32,
    unreadable: u32,
    repeated: u32,
    backwards: u32,
    max_color_error: i32,
    /// Frames showing the recording frame along the edges or the start tip in the middle.
    signals: u32,
    /// Frame index, position and colour of the first pixel taken for a screen signal.
    first_signal: Option<Sample>,
}

/// `scale` maps pattern positions in monitor pixels to video pixels.
fn analyze(file: &Path, scale: f64) -> windows::core::Result<Analysis> {
    let at = |(x, y): (i32, i32)| ((f64::from(x) * scale) as i32, (f64::from(y) * scale) as i32);
    let mut a = Analysis {
        size: (0, 0),
        decoded: 0,
        unreadable: 0,
        repeated: 0,
        backwards: 0,
        max_color_error: 0,
        signals: 0,
        first_signal: None,
    };
    let mut index = 0;
    let mut previous: Option<u32> = None;
    a.decoded = decode::frames(file, |f| {
        a.size = (f.width, f.height);
        let mut value = 0;
        let mut readable = true;
        for bit in 0..BITS {
            let (x, y) = at(pattern::bit_center(bit));
            let (r, g, b) = f.pixel(x, y);
            let level = (u32::from(r) + u32::from(g) + u32::from(b)) / 3;
            if level > 190 {
                value |= 1 << (BITS - 1 - bit);
            } else if level >= 65 {
                readable = false;
            }
        }
        if readable {
            let value = pattern::from_gray(value);
            match previous {
                Some(p) if value == p => a.repeated += 1,
                Some(p) if value < p => a.backwards += 1,
                _ => {}
            }
            previous = Some(value);
        } else {
            a.unreadable += 1;
        }
        for (i, &(r, g, b)) in PATCHES.iter().enumerate() {
            let (x, y) = at(pattern::patch_center(i));
            let (pr, pg, pb) = f.pixel(x, y);
            let error = [(pr, r), (pg, g), (pb, b)]
                .iter()
                .map(|&(p, e)| (i32::from(p) - i32::from(e)).abs())
                .max()
                .unwrap_or(0);
            a.max_color_error = a.max_color_error.max(error);
        }
        let (w, h) = (f.width as i32, f.height as i32);
        let edges = (0..w)
            .step_by(64)
            .flat_map(|x| [(x, 1), (x, 4), (x, h - 2), (x, h - 5)])
            .chain(
                (0..h)
                    .step_by(64)
                    .flat_map(|y| [(1, y), (4, y), (w - 2, y), (w - 5, y)]),
            );
        // Above the cursor, which sits in the middle of the screen.
        let tip = (-80..=80).step_by(16).map(|dx| (w / 2 + dx, h / 2 - 12));
        let off = |(r, g, b): (u8, u8, u8)| {
            let (er, eg, eb) = pattern::BACKGROUND;
            [(r, er), (g, eg), (b, eb)]
                .iter()
                .any(|&(p, e)| (i32::from(p) - i32::from(e)).abs() > COLOR_TOLERANCE)
        };
        if let Some((x, y)) = edges.chain(tip).find(|&(x, y)| off(f.pixel(x, y))) {
            a.signals += 1;
            a.first_signal.get_or_insert((index, x, y, f.pixel(x, y)));
        }
        index += 1;
    })?;
    Ok(a)
}

const WINDOW_SECONDS: u32 = 10;
const WINDOW_START: RECT = RECT {
    left: 100,
    top: 100,
    right: 900,
    bottom: 700,
};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Look {
    /// The pattern at its original size.
    Original,
    /// The pattern after it got wider, scaled down between black bars.
    Letterboxed,
    Black,
    Other,
}

/// Window mode: the recording follows a moved window, letterboxes it after a resize, turns black while
/// it is minimized and stops when it is closed.
pub fn check_window(exe: &Path, dir: &Path) -> Status {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let config = match write_config(dir, "balanced") {
        Ok(c) => c,
        Err(e) => return Status::Failed(e),
    };
    let pattern = Pattern::show(WINDOW_START);
    let hwnd = pattern.window();
    unsafe {
        // Windows only lets the process that got the last input take the foreground.
        keybd_event(VK_MENU.0 as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
        let _ = SetForegroundWindow(hwnd);
        keybd_event(VK_MENU.0 as u8, 0, KEYEVENTF_KEYUP, 0);
    }
    std::thread::sleep(Duration::from_millis(500));
    let window = hwnd.0 as isize;
    let steps = std::thread::spawn(move || {
        let hwnd = HWND(window as _);
        let at = |s: f32| std::thread::sleep(Duration::from_secs_f32(s));
        unsafe {
            at(2.5);
            let _ = MoveWindow(hwnd, 300, 200, 800, 600, true);
            at(2.0);
            let _ = MoveWindow(hwnd, 300, 200, 1000, 600, true);
            at(2.0);
            let _ = ShowWindow(hwnd, SW_MINIMIZE);
            at(1.5);
            let _ = ShowWindow(hwnd, SW_RESTORE);
            at(1.5);
        }
    });
    let run = std::thread::scope(|s| {
        let run = s.spawn(|| record(exe, &config, dir, "window", WINDOW_SECONDS));
        let _ = steps.join();
        drop(pattern);
        run.join()
            .unwrap_or_else(|_| Err("the recording thread crashed".into()))
    });
    let run = match run {
        Ok(run) => run,
        Err(e) => return Status::Failed(e),
    };
    let field = |key| json_field(&run.json, key).unwrap_or_default();
    if field("error") != "null" || field("file") == "null" {
        return Status::Failed(run.json);
    }
    let file = PathBuf::from(unescape(field("file").trim_matches('"')));
    let mut size = (0, 0);
    let mut looks = Vec::new();
    let mut backwards = 0;
    let mut previous = None;
    let decoded = decode::frames(&file, |f| {
        size = (f.width, f.height);
        let (look, value) = look(f);
        if let Some(v) = value {
            backwards += u32::from(previous.is_some_and(|p| v < p));
            previous = Some(v);
        }
        looks.push(look);
    });
    let _ = std::fs::remove_file(&file);
    if let Err(e) = decoded {
        return Status::Failed(format!("decode failed: {e}"));
    }
    let other = looks.iter().filter(|&&l| l == Look::Other).count();
    let mut runs: Vec<(Look, usize)> = Vec::new();
    for &l in &looks {
        match runs.last_mut() {
            Some((last, n)) if *last == l => *n += 1,
            _ => runs.push((l, 1)),
        }
    }
    let mut phases: Vec<Look> = Vec::new();
    for (l, n) in runs {
        if l != Look::Other && n >= 5 && phases.last() != Some(&l) {
            phases.push(l);
        }
    }
    let expected = [Look::Original, Look::Letterboxed, Look::Black, Look::Letterboxed];
    let detail = format!(
        "{}x{}, {} frames, end {}, phases {phases:?}, {other} in transition, {backwards} backwards",
        size.0,
        size.1,
        looks.len(),
        field("end"),
    );
    let mut failures = Vec::new();
    if size != (800, 600) {
        failures.push("size differs from the window's size when recording started");
    }
    if field("end") != "\"window-closed\"" {
        failures.push("closing the window did not stop the recording");
    }
    if phases != expected {
        failures.push("expected the window, then letterboxed, black while minimized, letterboxed");
    }
    if other * 10 > looks.len() || backwards > 0 {
        failures.push("too many frames that are not the window, or frames going backwards");
    }
    if failures.is_empty() {
        Status::Passed(detail)
    } else {
        Status::Failed(format!("{}\n{detail}", failures.join("; ")))
    }
}

fn look(f: &decode::Frame) -> (Look, Option<u32>) {
    let level = |(x, y): (i32, i32)| {
        let (r, g, b) = f.pixel(x, y);
        (u32::from(r) + u32::from(g) + u32::from(b)) / 3
    };
    let background = |p| (40..90).contains(&level(p));
    // The middle band holds the "window minimized" note.
    let probes = [(5, 5), (400, 150), (795, 595), (5, 595), (795, 5), (200, 450)];
    if probes.iter().all(|&p| level(p) < 25) {
        return (Look::Black, None);
    }
    // 1000x600 scaled into 800x600 is 800x480 with 60 px bars above and below.
    let scaled = |(x, y): (i32, i32)| (x * 4 / 5, 60 + y * 4 / 5);
    if background((5, 5)) {
        barcode(level).map_or((Look::Other, None), |v| (Look::Original, Some(v)))
    } else if level((5, 5)) < 25 && background((5, 70)) {
        barcode(|p| level(scaled(p))).map_or((Look::Other, None), |v| (Look::Letterboxed, Some(v)))
    } else {
        (Look::Other, None)
    }
}

fn barcode(level: impl Fn((i32, i32)) -> u32) -> Option<u32> {
    let mut value = 0;
    for bit in 0..BITS {
        match level(pattern::bit_center(bit)) {
            l if l > 190 => value |= 1 << (BITS - 1 - bit),
            l if l < 65 => {}
            _ => return None,
        }
    }
    Some(pattern::from_gray(value))
}

/// Region mode: Esc cancels without a file; a dragged selection is recorded at its size without the
/// picker in it; the next time the same selection is preselected and Enter alone starts.
pub fn check_region(exe: &Path, dir: &Path) -> Status {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let monitor = primary_monitor();
    let config = match write_config(dir, "balanced") {
        Ok(c) => c,
        Err(e) => return Status::Failed(e),
    };
    unsafe {
        let _ = SetCursorPos((monitor.left + monitor.right) / 2, (monitor.top + monitor.bottom) / 2);
    }
    let pattern = Pattern::show(monitor);
    std::thread::sleep(Duration::from_millis(500));
    let (x0, y0) = (monitor.left, monitor.top);
    let center = ((monitor.left + monitor.right) / 2, (monitor.top + monitor.bottom) / 2);
    let cancelled = picker_run(exe, &config, dir, move || {
        click(center);
        key(VK_ESCAPE);
    });
    let dragged = picker_run(exe, &config, dir, move || {
        drag((x0, y0), (x0 + 800, y0 + 240));
        key(VK_RETURN);
    });
    let remembered = picker_run(exe, &config, dir, move || {
        click((x0 + 400, y0 + 120));
        key(VK_RETURN);
    });
    drop(pattern);
    let mut failures = Vec::new();
    let mut details = Vec::new();
    match cancelled {
        Ok(run) if run.json.is_empty() => details.push("Esc cancelled".to_string()),
        Ok(run) => failures.push(format!("Esc did not cancel: {}", run.json)),
        Err(e) => failures.push(e),
    }
    for (name, run) in [("dragged", dragged), ("preselected", remembered)] {
        match run.and_then(|run| region_video(&run.json)) {
            Ok(detail) => details.push(format!("{name}: {detail}")),
            Err(e) => failures.push(format!("{name}: {e}")),
        }
    }
    let saved = std::fs::read_to_string(&config).unwrap_or_default();
    if !saved.contains("|0,0,800,240") {
        failures.push("last_region was not saved".into());
    }
    let detail = details.join("; ");
    if failures.is_empty() {
        Status::Passed(detail)
    } else {
        Status::Failed(format!("{}\n{detail}", failures.join("; ")))
    }
}

fn picker_run(exe: &Path, config: &Path, dir: &Path, steps: impl FnOnce() + Send + 'static) -> Result<Run, String> {
    let steps = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(5);
        while unsafe { FindWindowW(w!("RecwrenRegionPicker"), None) }.is_err() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        std::thread::sleep(Duration::from_millis(300));
        steps();
    });
    let run = record(exe, config, dir, "region", 3);
    let _ = steps.join();
    run
}

/// Checks a region recording of the pattern's top-left 800x240 and deletes it.
fn region_video(json: &str) -> Result<String, String> {
    let field = |key| json_field(json, key).unwrap_or_default();
    if field("error") != "null" || field("file") == "null" {
        return Err(json.to_string());
    }
    let file = PathBuf::from(unescape(field("file").trim_matches('"')));
    let analysis = analyze(&file, 1.0).map_err(|e| format!("decode failed: {e}"));
    let _ = std::fs::remove_file(&file);
    let a = analysis?;
    let detail = format!(
        "{}x{}, {} frames, {} unreadable, max colour error {}",
        a.size.0, a.size.1, a.decoded, a.unreadable, a.max_color_error
    );
    if a.size != (800, 240) {
        return Err(format!("size is not the selection; {detail}"));
    }
    if a.unreadable * 100 > a.decoded || a.backwards > 0 || a.max_color_error > COLOR_TOLERANCE {
        return Err(format!("the pattern is not recorded as it is on screen; {detail}"));
    }
    Ok(detail)
}

pub(crate) fn click(at: (i32, i32)) {
    unsafe {
        let _ = SetCursorPos(at.0, at.1);
        mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0);
        std::thread::sleep(Duration::from_millis(50));
        mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0);
    }
    std::thread::sleep(Duration::from_millis(200));
}

fn drag(from: (i32, i32), to: (i32, i32)) {
    unsafe {
        let _ = SetCursorPos(from.0, from.1);
        mouse_event(MOUSEEVENTF_LEFTDOWN, 0, 0, 0, 0);
        for i in 1..=10 {
            std::thread::sleep(Duration::from_millis(30));
            let _ = SetCursorPos(from.0 + (to.0 - from.0) * i / 10, from.1 + (to.1 - from.1) * i / 10);
        }
        std::thread::sleep(Duration::from_millis(50));
        mouse_event(MOUSEEVENTF_LEFTUP, 0, 0, 0, 0);
    }
    std::thread::sleep(Duration::from_millis(200));
}

pub(crate) fn key(vk: VIRTUAL_KEY) {
    unsafe {
        keybd_event(vk.0 as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
        keybd_event(vk.0 as u8, 0, KEYEVENTF_KEYUP, 0);
    }
}

/// The raw value of `key` in a flat JSON object.
pub(crate) fn json_field<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let start = json.find(&format!("\"{key}\":"))? + key.len() + 3;
    let rest = &json[start..];
    if let Some(body) = rest.strip_prefix('"') {
        let mut escaped = false;
        for (i, c) in body.char_indices() {
            match c {
                '\u{5c}' if !escaped => escaped = true,
                '"' if !escaped => return Some(&rest[..i + 2]),
                _ => escaped = false,
            }
        }
        None
    } else {
        rest.find([',', '}']).map(|end| &rest[..end])
    }
}

pub(crate) fn unescape(s: &str) -> String {
    s.replace("\u{5c}\u{5c}", "\u{5c}").replace("\u{5c}\"", "\"")
}

/// Frames the key bar or a click ripple may lag behind the screen content (budget: within 2 frames).
const OVERLAY_LAG: i64 = 2;

/// M4: a hotkey stays out of the key bar, and a key press and a click show up in the video no later
/// than two frames after the screen content of the same moment.
pub fn check_overlay(exe: &Path, dir: &Path) -> Status {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let monitor = primary_monitor();
    let config = match write_config(dir, "balanced") {
        Ok(c) => c,
        Err(e) => return Status::Failed(e),
    };
    let center = ((monitor.left + monitor.right) / 2, (monitor.top + monitor.bottom) / 2);
    unsafe {
        let _ = SetCursorPos(monitor.left + 5, monitor.top + 5);
    }
    let pattern = Pattern::show(monitor);
    std::thread::sleep(Duration::from_millis(500));
    let inputs = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(1500));
        let hotkey = pattern::counter();
        unsafe {
            for vk in [VK_CONTROL, VK_MENU, VK_W] {
                keybd_event(vk.0 as u8, 0, KEYBD_EVENT_FLAGS(0), 0);
            }
            for vk in [VK_W, VK_MENU, VK_CONTROL] {
                keybd_event(vk.0 as u8, 0, KEYEVENTF_KEYUP, 0);
            }
        }
        std::thread::sleep(Duration::from_millis(700));
        let pressed = pattern::counter();
        key(VK_A);
        std::thread::sleep(Duration::from_millis(700));
        let clicked = pattern::counter();
        click(center);
        (hotkey, pressed, clicked)
    });
    let run = record(exe, &config, dir, "desktop", 4);
    let marks = inputs.join();
    drop(pattern);
    let (run, (hotkey, pressed, clicked)) = match (run, marks) {
        (Ok(run), Ok(marks)) => (run, marks),
        (Err(e), _) => return Status::Failed(e),
        (_, Err(_)) => return Status::Failed("input thread panicked".into()),
    };
    let file = match json_field(&run.json, "file").filter(|f| *f != "null") {
        Some(f) => PathBuf::from(unescape(f.trim_matches('"'))),
        None => return Status::Failed(run.json),
    };
    // Per frame: pattern counter, dark key bar pixels in the bottom third, blue ripple pixels.
    let mut frames = Vec::new();
    let decoded = decode::frames(&file, |f| {
        let level = |(x, y): (i32, i32)| {
            let (r, g, b) = f.pixel(x, y);
            (u32::from(r) + u32::from(g) + u32::from(b)) / 3
        };
        let (w, h) = (f.width as i32, f.height as i32);
        let mut bar = 0;
        for y in (h * 2 / 3..h).step_by(4) {
            for x in (0..w).step_by(4) {
                bar += u32::from(level((x, y)) < 40);
            }
        }
        let (cx, cy) = (center.0 - monitor.left, center.1 - monitor.top);
        let mut ripple = 0;
        for y in (cy - 60..cy + 60).step_by(2) {
            for x in (cx - 60..cx + 60).step_by(2) {
                let (r, _, b) = f.pixel(x, y);
                ripple += u32::from(i32::from(b) - i32::from(r) > 60);
            }
        }
        frames.push((barcode(level), bar > 20, ripple > 5));
    });
    let _ = std::fs::remove_file(&file);
    if let Err(e) = decoded {
        return Status::Failed(format!("decode failed: {e}"));
    }
    let reached = |mark: u32| frames.iter().position(|f| f.0.is_some_and(|v| v >= mark));
    let first = |from: usize, seen: fn(&(Option<u32>, bool, bool)) -> bool| {
        frames.iter().skip(from).position(seen).map(|i| i + from)
    };
    let (Some(hot), Some(key_at), Some(click_at)) = (reached(hotkey), reached(pressed), reached(clicked)) else {
        return Status::Failed("the video does not reach the input moments".into());
    };
    let mut failures = Vec::new();
    // The overlay uses input up to the moment a frame is composed, so it may lead the captured screen.
    if frames[hot..key_at.saturating_sub(OVERLAY_LAG as usize)]
        .iter()
        .any(|f| f.1)
    {
        failures.push("the recording hotkey appeared in the key bar".to_string());
    }
    let key_lag = first(key_at.saturating_sub(OVERLAY_LAG as usize), |f| f.1).map(|i| i as i64 - key_at as i64);
    let click_lag = first(key_at, |f| f.2).map(|i| i as i64 - click_at as i64);
    for (what, lag) in [("key", key_lag), ("click", click_lag)] {
        match lag {
            None => failures.push(format!("the {what} never appeared")),
            Some(l) if l > OVERLAY_LAG => failures.push(format!("the {what} appeared {l} frames late")),
            Some(_) => {}
        }
    }
    let show = |lag: Option<i64>| lag.map_or("never".to_string(), |l| format!("{l} frames"));
    let detail = format!(
        "hotkey hidden over {} frames; key after {}; click after {}",
        key_at - hot,
        show(key_lag),
        show(click_lag)
    );
    if failures.is_empty() {
        Status::Passed(detail)
    } else {
        Status::Failed(format!("{}: {detail}", failures.join("; ")))
    }
}
