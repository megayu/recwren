use std::path::PathBuf;

use recwren_core::settings::{Settings, parse, render, template};
use windows::Win32::Storage::FileSystem::{MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW};
use windows::core::HSTRING;

/// `--config <file>`, or recwren.ini next to the exe.
pub fn path(config: Option<&str>) -> PathBuf {
    match config {
        Some(file) => PathBuf::from(file),
        None => std::env::current_exe()
            .unwrap_or_default()
            .with_file_name("recwren.ini"),
    }
}

pub struct Loaded {
    pub settings: Settings,
    /// The file is missing, so this is the first run.
    pub missing: bool,
    /// A newer Recwren wrote the file; it is read but never written.
    pub newer_version: bool,
}

/// Read once at startup; a missing or unreadable file means defaults.
pub fn load(config: Option<&str>) -> Loaded {
    match std::fs::read_to_string(path(config)) {
        Ok(text) => {
            let parsed = parse(&text);
            Loaded {
                settings: parsed.settings,
                missing: false,
                newer_version: parsed.newer_version,
            }
        }
        Err(_) => Loaded {
            settings: Settings::default(),
            missing: true,
            newer_version: false,
        },
    }
}

/// Writes every setting through a temporary file and an atomic replace, keeping comments and unknown
/// keys, unless a newer Recwren wrote the file. A new file starts from the commented template. False
/// when it cannot be written.
pub fn save(config: Option<&str>, settings: &Settings) -> bool {
    let path = path(config);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|_| template());
    if parse(&text).newer_version {
        return false;
    }
    let temp = path.with_extension("ini.tmp");
    if std::fs::write(&temp, render(&text, settings)).is_err() {
        return false;
    }
    let moved = unsafe {
        MoveFileExW(
            &HSTRING::from(temp.as_os_str()),
            &HSTRING::from(path.as_os_str()),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    };
    if moved.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    moved.is_ok()
}
