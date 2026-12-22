use std::path::PathBuf;

use recwren_core::settings::{Settings, parse, set_value};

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

/// Updates one key in the INI file, unless a newer Recwren wrote it.
pub fn save_value(config: Option<&str>, section: &str, key: &str, value: &str) {
    let path = path(config);
    let text = std::fs::read_to_string(&path).unwrap_or_default();
    if parse(&text).newer_version {
        return;
    }
    let _ = std::fs::write(&path, set_value(&text, section, key, value));
}
