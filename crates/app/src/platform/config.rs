use std::path::PathBuf;

use recwren_core::settings::{Settings, parse};

/// `--config <file>`, or recwren.ini next to the exe.
pub fn path(config: Option<&str>) -> PathBuf {
    match config {
        Some(file) => PathBuf::from(file),
        None => std::env::current_exe()
            .unwrap_or_default()
            .with_file_name("recwren.ini"),
    }
}

/// Read once at startup; a missing or unreadable file means defaults.
pub fn load(config: Option<&str>) -> Settings {
    std::fs::read_to_string(path(config))
        .map(|text| parse(&text).settings)
        .unwrap_or_default()
}
