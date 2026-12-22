use std::path::{Path, PathBuf};

use recwren_core::naming::{LocalTime, file_stem, unique_file_name};
use recwren_core::settings::Settings;
use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
use windows::Win32::System::Com::CoTaskMemFree;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::UI::Shell::{FOLDERID_Videos, KF_FLAG_DEFAULT, SHGetKnownFolderPath};
use windows::core::HSTRING;

/// Videos\Recwren.
pub fn default_dir() -> Option<PathBuf> {
    unsafe {
        let path = SHGetKnownFolderPath(&FOLDERID_Videos, KF_FLAG_DEFAULT, None).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.0 as *const _));
        Some(PathBuf::from(text?).join("Recwren"))
    }
}

pub fn dir(settings: &Settings) -> Option<PathBuf> {
    if settings.dir.is_empty() {
        default_dir()
    } else {
        Some(PathBuf::from(&settings.dir))
    }
}

pub fn free_space(dir: &Path) -> Option<u64> {
    let mut free = 0;
    unsafe { GetDiskFreeSpaceExW(&HSTRING::from(dir.as_os_str()), Some(&mut free), None, None).ok()? };
    Some(free)
}

fn local_time() -> LocalTime {
    let t = unsafe { GetLocalTime() };
    LocalTime {
        year: t.wYear,
        month: t.wMonth as u8,
        day: t.wDay as u8,
        hour: t.wHour as u8,
        minute: t.wMinute as u8,
        second: t.wSecond as u8,
    }
}

/// A fresh `(<name>.mp4.part, <name>.mp4)` pair in `dir`; the part file is written, then renamed when complete.
pub fn new_file(dir: &Path, label: &str) -> std::io::Result<(PathBuf, PathBuf)> {
    std::fs::create_dir_all(dir)?;
    let name = unique_file_name(&file_stem(local_time(), label), |n| {
        dir.join(n).exists() || dir.join(format!("{n}.part")).exists()
    });
    let file = dir.join(&name);
    Ok((dir.join(format!("{name}.part")), file))
}
