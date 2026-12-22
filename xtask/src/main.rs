//! Development tasks: `cargo xtask verify [--real [--long] | --plan]`, `cargo xtask dist` and `cargo xtask doctor`.

mod decode;
mod pattern;
mod recording;
mod sync;
mod tray;

use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};

const EXE_SIZE_LIMIT: u64 = 1_536 * 1024;
const EXE_SIZE_TARGET: u64 = 1_024 * 1024;
const IDLE_MEMORY_LIMIT: u64 = 8 * 1024 * 1024;
const IDLE_THREAD_LIMIT: u64 = 4;
const SETTINGS_OPEN_LIMIT: Duration = Duration::from_millis(200);
const SETTINGS_MEMORY_LIMIT: u64 = 10 * 1024 * 1024;
/// How close to the idle value memory must fall after the settings window closes.
const SETTINGS_RETURN_SLACK: u64 = 1024 * 1024;
const LONG_SYNC_SECONDS: u32 = 600;
const MIN_OS_BUILD: u32 = 19041;

/// Prints "<private working set bytes> <own threads> <all threads>". Budget 5 counts only threads whose
/// Win32 start address lies in recwren.exe; thread-pool workers of system DLLs and injected threads do not count.
const IDLE_PROBE: &str = r#"param([int]$ProcId)
Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class Th {
    [DllImport("kernel32.dll")] static extern IntPtr OpenThread(int access, bool inherit, int id);
    [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr h);
    [DllImport("ntdll.dll")] static extern int NtQueryInformationThread(IntPtr h, int cls, out IntPtr info, int len, IntPtr ret);
    public static long Start(int tid) {
        IntPtr h = OpenThread(0x40, false, tid);
        if (h == IntPtr.Zero) return -1;
        IntPtr a;
        int s = NtQueryInformationThread(h, 9, out a, IntPtr.Size, IntPtr.Zero);
        CloseHandle(h);
        return s == 0 ? a.ToInt64() : -2;
    }
}
"@
$g = Get-Process -Id $ProcId
$b = [int64]$g.MainModule.BaseAddress
$e = $b + $g.MainModule.ModuleMemorySize
$own = @($g.Threads | Where-Object { $a = [Th]::Start($_.Id); $a -ge $b -and $a -lt $e }).Count
$p = Get-CimInstance Win32_PerfFormattedData_PerfProc_Process -Filter "IDProcess=$ProcId"
[string]$p.WorkingSetPrivate + ' ' + $own + ' ' + $g.Threads.Count
"#;

/// Allowed direct dependencies per workspace package (check C19).
const DEPENDENCY_ALLOWLIST: &[(&str, &[&str])] = &[
    ("recwren-core", &[]),
    ("recwren", &["recwren-core", "windows", "windows-core"]),
    ("xtask", &["windows"]),
];

enum Status {
    Passed(String),
    Failed(String),
    Skipped(String),
    NotRun(String),
}

struct Report(Vec<(&'static str, Status)>);

impl Report {
    fn add(&mut self, name: &'static str, status: Status) {
        let (tag, detail) = match &status {
            Status::Passed(d) => ("passed", d),
            Status::Failed(d) => ("FAILED", d),
            Status::Skipped(d) => ("skipped", d),
            Status::NotRun(d) => ("not-run", d),
        };
        eprintln!("[xtask] {name}: {tag} {detail}");
        self.0.push((name, status));
    }

    fn finish(self) -> ExitCode {
        println!("\nSummary");
        let mut failed = false;
        for (name, status) in &self.0 {
            let (tag, detail) = match status {
                Status::Passed(d) => ("passed", d),
                Status::Failed(d) => {
                    failed = true;
                    ("FAILED", d)
                }
                Status::Skipped(d) => ("skipped", d),
                Status::NotRun(d) => ("not-run", d),
            };
            println!("  {tag:8} {name:16} {detail}");
        }
        if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["verify"] => verify(None),
        ["verify", "--real"] => verify(Some(false)),
        ["verify", "--real", "--long"] => verify(Some(true)),
        // For machines without the repository: runs only the real layer against a copied exe.
        ["verify", "--real", flags @ .., "--exe", exe] if matches!(flags, [] | ["--long"]) => {
            let _ = EXE.set(PathBuf::from(exe));
            let mut report = Report(Vec::new());
            real_layer(&mut report, !flags.is_empty());
            report.finish()
        }
        ["verify", "--plan"] => plan(),
        ["dist"] => dist(),
        ["doctor"] => doctor(),
        _ => {
            eprintln!("usage: cargo xtask verify [--real [--long] [--exe PATH] | --plan] | dist | doctor");
            ExitCode::from(2)
        }
    }
}

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap().to_path_buf()
}

fn cargo(args: &[&str]) -> Status {
    let ok = Command::new("cargo")
        .args(args)
        .current_dir(root())
        .status()
        .is_ok_and(|s| s.success());
    let line = format!("cargo {}", args.join(" "));
    if ok { Status::Passed(line) } else { Status::Failed(line) }
}

fn output(program: &str, args: &[&str]) -> Option<String> {
    let mut command = Command::new(program);
    // The repository is missing where only the real layer runs against a copied exe.
    if root().is_dir() {
        command.current_dir(root());
    }
    let out = command.args(args).output().ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Check A2: changes that can only be proven on real hardware.
fn needs_real(path: &str) -> bool {
    path.starts_with("crates/app/src/platform/")
        || path == "Cargo.lock"
        || path.starts_with("crates/core/src/encode_params")
}

fn changed_files() -> Vec<String> {
    let mut files: Vec<String> = output("git", &["status", "--porcelain=v1", "-uall"])
        .unwrap_or_default()
        .lines()
        .filter_map(|l| l.get(3..))
        .map(|p| p.rsplit(" -> ").next().unwrap_or(p).trim_matches('"').to_string())
        .collect();
    if let Ok(base) = std::env::var("VERIFY_BASE") {
        let range = format!("{base}...HEAD");
        files.extend(
            output("git", &["diff", "--name-only", &range])
                .unwrap_or_default()
                .lines()
                .map(str::to_string),
        );
    }
    files.sort();
    files.dedup();
    files
}

fn real_reason() -> Option<String> {
    changed_files().into_iter().find(|f| needs_real(f))
}

fn plan() -> ExitCode {
    println!("fast layer (V0-V2): always - fmt, clippy, dependency allowlist, tests, release exe size");
    match real_reason() {
        Some(f) => println!("real layer (V3-V6): REQUIRED - platform-related change: {f}"),
        None => println!("real layer (V3-V6): not required by changed files"),
    }
    if !interactive_desktop() {
        println!("unsupported here: real layer (no interactive desktop)");
    }
    ExitCode::SUCCESS
}

/// `real` is `None` for the fast layer only, `Some(long)` to add the real layer.
fn verify(real: Option<bool>) -> ExitCode {
    let mut report = Report(Vec::new());
    report.add("fmt", cargo(&["fmt", "--all", "--", "--check"]));
    report.add(
        "clippy",
        cargo(&[
            "clippy",
            "--workspace",
            "--all-targets",
            "--quiet",
            "--",
            "-D",
            "warnings",
        ]),
    );
    report.add("dependencies", check_dependencies());
    report.add("test", cargo(&["test", "--workspace", "--quiet"]));
    let built = cargo(&["build", "--release", "--package", "recwren", "--quiet"]);
    let built_ok = matches!(built, Status::Passed(_));
    report.add("release build", built);
    report.add(
        "exe size",
        if built_ok {
            check_exe_size()
        } else {
            Status::NotRun("release build failed".into())
        },
    );

    if let Some(long) = real {
        if !built_ok {
            report.add("real layer", Status::NotRun("release build failed".into()));
        } else {
            real_layer(&mut report, long);
        }
    } else {
        let status = match real_reason() {
            Some(f) => Status::NotRun(format!("REQUIRED before merge, platform-related change: {f}")),
            None => Status::NotRun("not required by changed files".into()),
        };
        report.add("real layer", status);
    }
    report.finish()
}

fn real_layer(report: &mut Report, long: bool) {
    report.add(
        "exe",
        match sha256(&exe_path()) {
            Some(hash) => Status::Passed(format!("{} sha256 {hash}", exe_path().display())),
            None => Status::Failed(format!("cannot hash {}", exe_path().display())),
        },
    );
    if !interactive_desktop() {
        report.add("real layer", Status::Skipped("no interactive desktop".into()));
        return;
    }
    report.add("hotkeys", check_hotkeys());
    report.add("idle", check_idle());
    report.add("region hotkey", tray::check_picker(&exe_path(), &temp_dir("picker")));
    report.add(
        "recording",
        recording::check(&exe_path(), &temp_dir("recording"), "balanced"),
    );
    report.add(
        "small recording",
        recording::check(&exe_path(), &temp_dir("small"), "small"),
    );
    report.add(
        "window recording",
        recording::check_window(&exe_path(), &temp_dir("window")),
    );
    report.add(
        "region recording",
        recording::check_region(&exe_path(), &temp_dir("region")),
    );
    report.add("overlay", recording::check_overlay(&exe_path(), &temp_dir("overlay")));
    if long {
        let (idle, sync) = tray::idle_during(&exe_path(), &temp_dir("idle-long"), || {
            sync::check(&exe_path(), &temp_dir("sync"), LONG_SYNC_SECONDS, true)
        });
        report.add("audio sync", sync);
        report.add("idle long", idle);
    } else {
        report.add("audio sync", sync::check(&exe_path(), &temp_dir("sync"), 30, false));
    }
}

/// Lowercase hex SHA-256 of a file.
fn sha256(path: &Path) -> Option<String> {
    let text = output("certutil", &["-hashfile", path.to_str()?, "SHA256"])?;
    let hash: String = text.lines().nth(1)?.split_whitespace().collect();
    (hash.len() == 64).then(|| hash.to_lowercase())
}

/// Builds the release exe once and puts it with its SHA-256 under target/dist/<version>; the real
/// layer is then run on that file with `--exe`, and the same file is published.
fn dist() -> ExitCode {
    if !matches!(
        cargo(&["build", "--release", "--package", "recwren", "--quiet"]),
        Status::Passed(_)
    ) {
        eprintln!("release build failed");
        return ExitCode::FAILURE;
    }
    let dir = root().join("target/dist").join(env!("CARGO_PKG_VERSION"));
    let exe = dir.join("recwren.exe");
    let copied =
        std::fs::create_dir_all(&dir).and_then(|()| std::fs::copy(root().join("target/release/recwren.exe"), &exe));
    let Some(hash) = copied.ok().and_then(|_| sha256(&exe)) else {
        eprintln!("cannot copy or hash {}", exe.display());
        return ExitCode::FAILURE;
    };
    if std::fs::write(dir.join("recwren.exe.sha256"), format!("{hash} *recwren.exe\n")).is_err() {
        eprintln!("cannot write the checksum file");
        return ExitCode::FAILURE;
    }
    println!("{}\nsha256 {hash}", exe.display());
    ExitCode::SUCCESS
}

fn check_dependencies() -> Status {
    for (package, allowed) in DEPENDENCY_ALLOWLIST {
        let Some(tree) = output(
            "cargo",
            &[
                "tree",
                "--quiet",
                "-e",
                "normal,build",
                "--prefix",
                "depth",
                "--package",
                package,
                "--target",
                "x86_64-pc-windows-msvc",
            ],
        ) else {
            return Status::Failed(format!("cargo tree failed for {package}"));
        };
        for line in tree.lines() {
            let Some(name) = line.strip_prefix('1').and_then(|l| l.split(' ').next()) else {
                continue;
            };
            if !allowed.contains(&name) {
                return Status::Failed(format!("{package} depends on '{name}', which is not in the allowlist"));
            }
        }
    }
    Status::Passed("direct dependencies match the allowlist".into())
}

static EXE: OnceLock<PathBuf> = OnceLock::new();

fn exe_path() -> PathBuf {
    EXE.get()
        .cloned()
        .unwrap_or_else(|| root().join("target/release/recwren.exe"))
}

fn check_exe_size() -> Status {
    let Ok(meta) = std::fs::metadata(exe_path()) else {
        return Status::Failed("target/release/recwren.exe missing".into());
    };
    let size = meta.len();
    let detail = format!(
        "{} KB (limit {} KB, target {} KB)",
        size / 1024,
        EXE_SIZE_LIMIT / 1024,
        EXE_SIZE_TARGET / 1024
    );
    if size <= EXE_SIZE_LIMIT {
        Status::Passed(detail)
    } else {
        Status::Failed(detail)
    }
}

fn interactive_desktop() -> bool {
    if std::env::var("SESSIONNAME").is_ok_and(|s| s == "Console" || s.starts_with("RDP-")) {
        return true;
    }
    // Shells started by remote agents lack SESSIONNAME; `query session` marks the current session with '>'.
    Command::new("query")
        .arg("session")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).into_owned())
        .is_ok_and(|text| {
            text.lines()
                .any(|l| l.starts_with('>') && !l.starts_with(">services") && l.contains("Active"))
        })
}

fn temp_dir(case: &str) -> PathBuf {
    let dir = exe_path().with_file_name("verify").join(case);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// P5: the default hotkeys must be free on this machine.
fn check_hotkeys() -> Status {
    let config = temp_dir("hotkeys").join("recwren.ini");
    let out = Command::new(exe_path())
        .args(["check-hotkeys", "--json", "--config"])
        .arg(&config)
        .output();
    match out {
        Ok(o) => {
            let text = String::from_utf8_lossy(&o.stdout).trim().to_string();
            if o.status.success() {
                Status::Passed(text)
            } else {
                Status::Failed(text)
            }
        }
        Err(e) => Status::Failed(e.to_string()),
    }
}

/// Budgets 2, 5, 6 and 23, plus single instance: a second launch exits and opens the settings window.
fn check_idle() -> Status {
    let dir = temp_dir("idle");
    let tray = match tray::Tray::start(&exe_path(), &dir) {
        Ok(t) => t,
        Err(e) => return Status::Failed(e),
    };
    let result = measure_idle(&tray, &dir);
    match tray.stop() {
        Ok(()) => result,
        Err(e) => Status::Failed(e),
    }
}

fn measure_idle(tray: &tray::Tray, dir: &Path) -> Status {
    std::thread::sleep(Duration::from_secs(10));
    let (memory, threads, all_threads) = match probe(tray.pid(), dir) {
        Ok(v) => v,
        Err(e) => return Status::Failed(e),
    };
    let started = Instant::now();
    let mut second = match Command::new(exe_path()).arg("--config").arg(&tray.config).spawn() {
        Ok(c) => c,
        Err(e) => return Status::Failed(e.to_string()),
    };
    let exited = tray::wait_for(Duration::from_secs(3), || second.try_wait().ok().flatten());
    match exited {
        Some(s) if s.success() => {}
        Some(s) => return Status::Failed(format!("second instance exited with {s}")),
        None => {
            let _ = second.kill();
            return Status::Failed("second instance did not exit within 3 s".into());
        }
    }
    let Some(settings) = tray::wait_for(Duration::from_secs(3), tray::settings_window) else {
        return Status::Failed("the second launch did not open the settings window".into());
    };
    let open = started.elapsed();
    std::thread::sleep(Duration::from_secs(1));
    let opened = probe(tray.pid(), dir).map(|v| v.0);
    unsafe {
        let _ = PostMessageW(Some(settings), WM_CLOSE, WPARAM(0), LPARAM(0));
    }
    let _ = tray::wait_for(Duration::from_secs(3), || {
        tray::settings_window().is_none().then_some(())
    });
    std::thread::sleep(Duration::from_secs(2));
    let closed = probe(tray.pid(), dir).map(|v| v.0);
    let (Ok(opened), Ok(closed)) = (opened, closed) else {
        return Status::Failed("cannot read process counters with the settings window".into());
    };
    let kb = |b: u64| b / 1024;
    let detail = format!(
        "private working set {} KB (limit {} KB), own threads {threads} (limit {IDLE_THREAD_LIMIT}, {all_threads} in total), second instance exited;\n\
         {} (budget 6); settings window opened in {} ms (limit {} ms), +{} KB open (limit {} KB), +{} KB after closing",
        kb(memory),
        kb(IDLE_MEMORY_LIMIT),
        tray::startup(tray).unwrap_or_else(|e| e),
        open.as_millis(),
        SETTINGS_OPEN_LIMIT.as_millis(),
        kb(opened.saturating_sub(memory)),
        kb(SETTINGS_MEMORY_LIMIT),
        kb(closed.saturating_sub(memory)),
    );
    let ok = memory <= IDLE_MEMORY_LIMIT
        && threads <= IDLE_THREAD_LIMIT
        && tray::startup(tray).is_ok()
        && open <= SETTINGS_OPEN_LIMIT
        && opened.saturating_sub(memory) <= SETTINGS_MEMORY_LIMIT
        && closed <= memory + SETTINGS_RETURN_SLACK;
    if ok {
        Status::Passed(detail)
    } else {
        Status::Failed(detail)
    }
}

/// Private working set, own threads and all threads of a process.
fn probe(pid: u32, dir: &Path) -> Result<(u64, u64, u64), String> {
    let probe = dir.join("probe.ps1");
    std::fs::write(&probe, IDLE_PROBE).map_err(|_| "cannot write probe script".to_string())?;
    let (probe, pid) = (probe.display().to_string(), pid.to_string());
    let args = [
        "-NoProfile",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
        &probe,
        "-ProcId",
        &pid,
    ];
    let text = output("powershell", &args).ok_or("cannot read process counters")?;
    let mut values = text.split_whitespace().filter_map(|v| v.parse::<u64>().ok());
    match (values.next(), values.next(), values.next()) {
        (Some(m), Some(t), Some(a)) => Ok((m, t, a)),
        _ => Err(format!("unexpected counter output '{}'", text.trim())),
    }
}

fn doctor() -> ExitCode {
    let mut report = Report(Vec::new());
    let wanted = std::fs::read_to_string(root().join("rust-toolchain.toml"))
        .ok()
        .and_then(|t| {
            t.lines()
                .find_map(|l| l.strip_prefix("channel = ").map(|v| v.trim_matches('"').to_string()))
        })
        .unwrap_or_default();
    report.add(
        "rust",
        match output("rustc", &["--version"]) {
            Some(v) if v.contains(&wanted) => Status::Passed(v.trim().into()),
            _ => Status::Failed(format!("install rustup; rust-toolchain.toml pins {wanted}")),
        },
    );
    let vswhere = r"C:\Program Files (x86)\Microsoft Visual Studio\Installer\vswhere.exe";
    let msvc = output(
        vswhere,
        &[
            "-latest",
            "-products",
            "*",
            "-requires",
            "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
            "-property",
            "installationPath",
        ],
    )
    .filter(|p| !p.trim().is_empty());
    report.add(
        "msvc",
        match msvc {
            Some(p) => Status::Passed(p.trim().into()),
            None => Status::Failed(
                "install Visual Studio 2022 Build Tools with the C++ build tools (VCTools workload)".into(),
            ),
        },
    );
    let sdk = Path::new(r"C:\Program Files (x86)\Windows Kits\10\Lib");
    let has_sdk = std::fs::read_dir(sdk)
        .map(|entries| {
            entries
                .flatten()
                .any(|e| e.path().join(r"um\x64\kernel32.lib").exists())
        })
        .unwrap_or(false);
    report.add(
        "windows sdk",
        if has_sdk {
            Status::Passed(sdk.display().to_string())
        } else {
            Status::Failed("install a Windows 10/11 SDK".into())
        },
    );
    let build = output("cmd", &["/c", "ver"]).and_then(|v| {
        v.split("10.0.")
            .nth(1)
            .and_then(|r| r.split(['.', ']']).next().and_then(|b| b.parse::<u32>().ok()))
    });
    report.add(
        "os build",
        match build {
            Some(b) if b >= MIN_OS_BUILD => Status::Passed(format!("10.0.{b}")),
            Some(b) => Status::Failed(format!("10.0.{b} is older than {MIN_OS_BUILD}")),
            None => Status::Failed("cannot read OS build".into()),
        },
    );
    report.add(
        "desktop",
        if interactive_desktop() {
            Status::Passed("interactive session".into())
        } else {
            Status::Skipped("no interactive desktop: real layer cannot run here".into())
        },
    );
    report.finish()
}

#[cfg(test)]
mod tests {
    use super::needs_real;

    #[test]
    fn real_layer_rule() {
        let cases = [
            ("crates/app/src/platform/tray.rs", true),
            ("Cargo.lock", true),
            ("crates/core/src/encode_params.rs", true),
            ("crates/core/src/hotkey.rs", false),
            ("crates/app/src/main.rs", false),
            ("xtask/src/main.rs", false),
            ("AGENTS.md", false),
        ];
        for (path, expected) in cases {
            assert_eq!(needs_real(path), expected, "{path}");
        }
    }
}
