//! V3: record a test pattern with the release exe, decode the MP4 and check content, timing and resources.

use std::io::Read;
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{FILETIME, HANDLE, POINT};
use windows::Win32::Graphics::Gdi::{GetMonitorInfoW, MONITOR_DEFAULTTOPRIMARY, MONITORINFO, MonitorFromPoint};
use windows::Win32::System::Threading::GetProcessTimes;
use windows::Win32::UI::HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext};
use windows::Win32::UI::WindowsAndMessaging::SetCursorPos;

use crate::Status;
use crate::decode;
use crate::pattern::{self, BITS, PATCHES, Pattern};

const SECONDS: u32 = 10;
const FPS: u32 = 30;
const PRIVATE_LIMIT: u64 = 80 * 1024 * 1024;
const COLOR_TOLERANCE: i32 = 24;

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

struct Run {
    json: String,
    peak_private: u64,
    cpu: Duration,
    wall: Duration,
    gpu_dedicated: Option<u64>,
}

pub fn check(exe: &Path, dir: &Path) -> Status {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    let monitor = unsafe {
        let handle = MonitorFromPoint(POINT::default(), MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        let _ = GetMonitorInfoW(handle, &mut info);
        info.rcMonitor
    };
    let config = dir.join("recwren.ini");
    let ini = format!(
        "[capture]\ndesktop_taskbar=1\n\n[output]\nfps={FPS}\ndir={}\n",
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
    let run = record(exe, &config, dir);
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
    let size = (
        (monitor.right - monitor.left) as u32,
        (monitor.bottom - monitor.top) as u32,
    );
    let analysis = match analyze(&file) {
        Ok(a) => a,
        Err(e) => return Status::Failed(format!("decode failed: {e}")),
    };
    let frames: u64 = field("frames").parse().unwrap_or(0);
    let dropped: u64 = field("dropped").parse().unwrap_or(0);
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()) as f64;
    let cpu_pct = run.cpu.as_secs_f64() / run.wall.as_secs_f64() / threads * 100.0;
    let gpu = run
        .gpu_dedicated
        .map_or("n/a".into(), |b| format!("{} MB", b / 1024 / 1024));
    let detail = format!(
        "{}x{} @{FPS} for {} ms, {} frames, {} dropped, {} KB, first frame {} ms,\nencoder {} (hardware {}), adapter {},\n\
         peak private {} MB, CPU {cpu_pct:.1}% of all cores, GPU dedicated {gpu},\n\
         decoded {} frames, {} unreadable, {} repeated, {} backwards, max colour error {}",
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
    );
    let _ = std::fs::remove_file(&file);
    let mut failures = Vec::new();
    if analysis.size != size {
        failures.push(format!("size {:?} differs from the monitor {size:?}", analysis.size));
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
    if dropped * 200 > frames + dropped {
        failures.push("more than 0.5% dropped frames (budget 15)".into());
    }
    if run.peak_private > PRIVATE_LIMIT {
        failures.push("peak private memory over 80 MB (budget 11)".into());
    }
    if failures.is_empty() {
        Status::Passed(detail)
    } else {
        Status::Failed(format!("{}\n{detail}", failures.join("; ")))
    }
}

fn record(exe: &Path, config: &Path, dir: &Path) -> Result<Run, String> {
    let started = Instant::now();
    let mut child = Command::new(exe)
        .args([
            "record",
            "desktop",
            "--seconds",
            &SECONDS.to_string(),
            "--json",
            "--config",
        ])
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
    let deadline = started + Duration::from_secs(u64::from(SECONDS) + 30);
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
    let cpu = unsafe {
        let (mut created, mut exited, mut kernel, mut user) = Default::default();
        let _ = GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user);
        filetime(kernel) + filetime(user)
    };
    let mut json = String::new();
    if let Some(mut out) = child.stdout.take() {
        let _ = out.read_to_string(&mut json);
    }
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
    })
}

fn filetime(t: FILETIME) -> Duration {
    Duration::from_nanos(((u64::from(t.dwHighDateTime) << 32) | u64::from(t.dwLowDateTime)) * 100)
}

struct Analysis {
    size: (u32, u32),
    decoded: u32,
    unreadable: u32,
    repeated: u32,
    backwards: u32,
    max_color_error: i32,
}

fn analyze(file: &Path) -> windows::core::Result<Analysis> {
    let mut a = Analysis {
        size: (0, 0),
        decoded: 0,
        unreadable: 0,
        repeated: 0,
        backwards: 0,
        max_color_error: 0,
    };
    let mut previous: Option<u32> = None;
    a.decoded = decode::frames(file, |f| {
        a.size = (f.width, f.height);
        let mut value = 0;
        let mut readable = true;
        for bit in 0..BITS {
            let (x, y) = pattern::bit_center(bit);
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
            let (x, y) = pattern::patch_center(i);
            let (pr, pg, pb) = f.pixel(x, y);
            let error = [(pr, r), (pg, g), (pb, b)]
                .iter()
                .map(|&(p, e)| (i32::from(p) - i32::from(e)).abs())
                .max()
                .unwrap_or(0);
            a.max_color_error = a.max_color_error.max(error);
        }
    })?;
    Ok(a)
}

/// The raw value of `key` in a flat JSON object.
fn json_field<'a>(json: &'a str, key: &str) -> Option<&'a str> {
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

fn unescape(s: &str) -> String {
    s.replace("\u{5c}\u{5c}", "\u{5c}").replace("\u{5c}\"", "\"")
}
