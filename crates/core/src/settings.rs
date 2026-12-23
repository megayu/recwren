//! Settings model and INI v1 parsing. Unknown keys are ignored; invalid values fall back to the default.

use crate::encode_params::Quality;
use crate::hotkey::{Action, Hotkey};
use crate::lang::Lang;

pub const VERSION: u32 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Anchor {
    TopLeft,
    TopCenter,
    TopRight,
    MiddleLeft,
    Center,
    MiddleRight,
    BottomLeft,
    BottomCenter,
    BottomRight,
}

const ANCHORS: [(&str, Anchor); 9] = [
    ("top-left", Anchor::TopLeft),
    ("top-center", Anchor::TopCenter),
    ("top-right", Anchor::TopRight),
    ("middle-left", Anchor::MiddleLeft),
    ("center", Anchor::Center),
    ("middle-right", Anchor::MiddleRight),
    ("bottom-left", Anchor::BottomLeft),
    ("bottom-center", Anchor::BottomCenter),
    ("bottom-right", Anchor::BottomRight),
];

impl Anchor {
    /// In reading order, the order of the position grid.
    pub const ALL: [Anchor; 9] = [
        Anchor::TopLeft,
        Anchor::TopCenter,
        Anchor::TopRight,
        Anchor::MiddleLeft,
        Anchor::Center,
        Anchor::MiddleRight,
        Anchor::BottomLeft,
        Anchor::BottomCenter,
        Anchor::BottomRight,
    ];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum KeySize {
    Small,
    Medium,
    Large,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Theme {
    Dark,
    Light,
    Yellow,
    /// `keys_bg`, `keys_fg` and `keys_opacity`.
    Custom,
}

const SIZES: [(&str, KeySize); 3] = [("s", KeySize::Small), ("m", KeySize::Medium), ("l", KeySize::Large)];

const THEMES: [(&str, Theme); 4] = [
    ("dark", Theme::Dark),
    ("light", Theme::Light),
    ("yellow", Theme::Yellow),
    ("custom", Theme::Custom),
];

const QUALITIES: [(&str, Quality); 3] = [
    ("clear", Quality::Clear),
    ("balanced", Quality::Balanced),
    ("small", Quality::Small),
];

const LANGS: [(&str, Option<Lang>); 3] = [("auto", None), ("zh", Some(Lang::Zh)), ("en", Some(Lang::En))];

/// The value named `name` in an INI value table.
fn named<T: Copy>(table: &[(&str, T)], name: &str) -> Option<T> {
    table.iter().find(|(n, _)| *n == name).map(|&(_, v)| v)
}

/// The INI name of `value`; every table lists all values.
fn name_of<T: PartialEq>(table: &[(&'static str, T)], value: T) -> String {
    table
        .iter()
        .find(|(_, v)| *v == value)
        .map_or_else(String::new, |(n, _)| (*n).to_string())
}

/// Ranges the settings window offers; INI values outside them fall back to the default.
pub const MARGIN_RANGE: (u32, u32) = (2, 20);
pub const OPACITY_RANGE: (u32, u32) = (30, 100);
pub const MAX_RANGE: (u32, u32) = (3, 12);
pub const LINGER_RANGE: (u32, u32) = (1000, 5000);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Settings {
    /// Indexed like `Action::ALL`.
    pub hotkeys: [Hotkey; 3],
    pub desktop_taskbar: bool,
    pub system_audio: bool,
    pub microphone: bool,
    pub keys_enabled: bool,
    pub keys_anchor: Anchor,
    pub keys_margin_pct: u32,
    pub keys_size: KeySize,
    pub keys_theme: Theme,
    /// 0xRRGGBB colours and opacity in percent for the custom theme.
    pub keys_bg: u32,
    pub keys_fg: u32,
    pub keys_opacity: u32,
    pub keys_max: u32,
    pub keys_linger_ms: u32,
    pub click_ripple: bool,
    pub quality: Quality,
    pub fps: u32,
    /// Empty means the default folder (Videos\Recwren).
    pub dir: String,
    /// None follows the Windows display language. Read at startup only.
    pub lang: Option<Lang>,
    pub last_region: String,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            hotkeys: Action::ALL.map(Action::default_hotkey),
            desktop_taskbar: false,
            system_audio: false,
            microphone: false,
            keys_enabled: true,
            keys_anchor: Anchor::BottomCenter,
            keys_margin_pct: 6,
            keys_size: KeySize::Medium,
            keys_theme: Theme::Dark,
            keys_bg: 0x2B2B2B,
            keys_fg: 0xFFFFFF,
            keys_opacity: 80,
            keys_max: 8,
            keys_linger_ms: 2000,
            click_ripple: true,
            quality: Quality::Balanced,
            fps: 30,
            dir: String::new(),
            lang: None,
            last_region: String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Loaded {
    pub settings: Settings,
    /// Written by a newer Recwren: use it, but never write it back.
    pub newer_version: bool,
}

pub fn parse(text: &str) -> Loaded {
    let text = without_bom(text);
    let mut s = Settings::default();
    let mut newer_version = false;
    let mut section = String::new();
    for line in text.lines() {
        let line = line.trim().trim_start_matches('\u{feff}');
        if line.is_empty() || line.starts_with([';', '#']) {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            section = name.trim().to_ascii_lowercase();
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim().to_ascii_lowercase(), value.trim());
        let flag = |current: bool| match value {
            "1" => true,
            "0" => false,
            _ => current,
        };
        let number = |current: u32, min: u32, max: u32| {
            value
                .parse()
                .ok()
                .filter(|v| (min..=max).contains(v))
                .unwrap_or(current)
        };
        match (section.as_str(), key.as_str()) {
            ("meta", "version") => newer_version = value.parse::<u32>().is_ok_and(|v| v > VERSION),
            ("hotkeys", name) => {
                if let (Some(i), Ok(hotkey)) = (Action::ALL.iter().position(|a| a.name() == name), Hotkey::parse(value))
                {
                    s.hotkeys[i] = hotkey;
                }
            }
            ("capture", "desktop_taskbar") => s.desktop_taskbar = flag(s.desktop_taskbar),
            ("capture", "system_audio") => s.system_audio = flag(s.system_audio),
            ("capture", "microphone") => s.microphone = flag(s.microphone),
            ("keys", "enabled") => s.keys_enabled = flag(s.keys_enabled),
            ("keys", "anchor") => s.keys_anchor = named(&ANCHORS, value).unwrap_or(s.keys_anchor),
            ("keys", "margin_pct") => s.keys_margin_pct = number(s.keys_margin_pct, MARGIN_RANGE.0, MARGIN_RANGE.1),
            ("keys", "size") => s.keys_size = named(&SIZES, value).unwrap_or(s.keys_size),
            ("keys", "theme") => s.keys_theme = named(&THEMES, value).unwrap_or(s.keys_theme),
            ("keys", "bg") => s.keys_bg = color(value).unwrap_or(s.keys_bg),
            ("keys", "fg") => s.keys_fg = color(value).unwrap_or(s.keys_fg),
            ("keys", "opacity") => s.keys_opacity = number(s.keys_opacity, OPACITY_RANGE.0, OPACITY_RANGE.1),
            ("keys", "max") => s.keys_max = number(s.keys_max, MAX_RANGE.0, MAX_RANGE.1),
            ("keys", "linger_ms") => s.keys_linger_ms = number(s.keys_linger_ms, LINGER_RANGE.0, LINGER_RANGE.1),
            ("mouse", "click_ripple") => s.click_ripple = flag(s.click_ripple),
            ("output", "quality") => s.quality = named(&QUALITIES, value).unwrap_or(s.quality),
            ("output", "fps") => s.fps = if value == "60" { 60 } else { 30 },
            ("output", "dir") => s.dir = value.to_string(),
            ("ui", "lang") => s.lang = named(&LANGS, value).unwrap_or(s.lang),
            ("state", "last_region") => s.last_region = value.to_string(),
            _ => {}
        }
    }
    Loaded {
        settings: s,
        newer_version,
    }
}

fn color(value: &str) -> Option<u32> {
    let hex = value.strip_prefix('#').filter(|h| h.len() == 6)?;
    u32::from_str_radix(hex, 16).ok()
}

/// Notepad may save UTF-8 with a byte order mark.
fn without_bom(text: &str) -> &str {
    text.strip_prefix('\u{feff}').unwrap_or(text)
}

/// Every persisted value as `(section, key, value)`, in INI v1 order.
pub fn entries(s: &Settings) -> Vec<(&'static str, &'static str, String)> {
    let flag = |b: bool| if b { "1" } else { "0" }.to_string();
    let mut out = vec![("meta", "version", VERSION.to_string())];
    for (action, hotkey) in Action::ALL.iter().zip(&s.hotkeys) {
        out.push(("hotkeys", action.name(), hotkey.to_string()));
    }
    out.extend([
        ("capture", "desktop_taskbar", flag(s.desktop_taskbar)),
        ("capture", "system_audio", flag(s.system_audio)),
        ("capture", "microphone", flag(s.microphone)),
        ("keys", "enabled", flag(s.keys_enabled)),
        ("keys", "anchor", name_of(&ANCHORS, s.keys_anchor)),
        ("keys", "margin_pct", s.keys_margin_pct.to_string()),
        ("keys", "size", name_of(&SIZES, s.keys_size)),
        ("keys", "theme", name_of(&THEMES, s.keys_theme)),
        ("keys", "bg", format!("#{:06X}", s.keys_bg)),
        ("keys", "fg", format!("#{:06X}", s.keys_fg)),
        ("keys", "opacity", s.keys_opacity.to_string()),
        ("keys", "max", s.keys_max.to_string()),
        ("keys", "linger_ms", s.keys_linger_ms.to_string()),
        ("mouse", "click_ripple", flag(s.click_ripple)),
        ("output", "quality", name_of(&QUALITIES, s.quality)),
        ("output", "fps", s.fps.to_string()),
        ("output", "dir", s.dir.clone()),
        ("ui", "lang", name_of(&LANGS, s.lang)),
        ("state", "last_region", s.last_region.clone()),
    ]);
    out
}

/// A new INI: every key, empty. Only `lang` is commented; it has no control in the settings window.
pub fn template() -> String {
    let mut out = String::new();
    let mut current = "";
    for (section, key, _) in entries(&Settings::default()) {
        if section != current {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(&format!("[{section}]\n"));
            current = section;
        }
        if (section, key) == ("ui", "lang") {
            out.push_str("; auto = follow Windows, zh = Chinese, en = English; applies after a restart\n");
        }
        out.push_str(&format!("{key}=\n"));
    }
    out
}

/// `text` with every value of `s` written in, keeping comments and unknown keys.
pub fn render(text: &str, s: &Settings) -> String {
    entries(s)
        .iter()
        .fold(without_bom(text).to_string(), |text, (section, key, value)| {
            set_value(&text, section, key, value)
        })
}

/// `text` with `key` in `[section]` set to `value`, keeping every other line as it is.
pub fn set_value(text: &str, section: &str, key: &str, value: &str) -> String {
    let newline = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
    let entry = format!("{key}={value}");
    let header = |l: &str| {
        l.trim()
            .strip_prefix('[')
            .and_then(|l| l.strip_suffix(']'))
            .map(|n| n.trim().to_ascii_lowercase())
    };
    let start = lines.iter().position(|l| header(l).as_deref() == Some(section));
    match start {
        Some(start) => {
            let end = (start + 1..lines.len())
                .find(|&i| header(&lines[i]).is_some())
                .unwrap_or(lines.len());
            let existing = (start + 1..end).find(|&i| {
                lines[i]
                    .split_once('=')
                    .is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case(key))
            });
            match existing {
                Some(i) => lines[i] = entry,
                None => {
                    let last = (start..end)
                        .rev()
                        .find(|&i| !lines[i].trim().is_empty())
                        .unwrap_or(start);
                    lines.insert(last + 1, entry);
                }
            }
        }
        None => {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.push(format!("[{section}]"));
            lines.push(entry);
        }
    }
    let mut out = lines.join(newline);
    out.push_str(newline);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ini_v1() {
        assert_eq!(
            parse(""),
            Loaded {
                settings: Settings::default(),
                newer_version: false
            }
        );
        let text = "[meta]\nversion=1\n\n[hotkeys]\ndesktop=Ctrl+Shift+F9\nwindow=nonsense\n\n[capture]\ndesktop_taskbar=1\n\
                    microphone=yes\n\n[keys]\nanchor=top-right\nmargin_pct=99\nsize=l\ntheme=yellow\nmax=12\nlinger_ms=100\n\n\
                    [output]\nquality=small\nfps=60\ndir=D:/Videos\nunknown=1\n\n[ui]\nlang=en\n\n[future]\nkey=value\n";
        let loaded = parse(text);
        let s = &loaded.settings;
        let defaults = Settings::default();
        assert!(!loaded.newer_version);
        assert_eq!(s.hotkeys[0].to_string(), "Ctrl+Shift+F9");
        assert_eq!(s.hotkeys[1], defaults.hotkeys[1]);
        assert!(s.desktop_taskbar);
        assert!(!s.microphone);
        assert_eq!(s.keys_anchor, Anchor::TopRight);
        assert_eq!(s.keys_margin_pct, defaults.keys_margin_pct);
        assert_eq!(
            (s.keys_size, s.keys_theme, s.keys_max),
            (KeySize::Large, Theme::Yellow, 12)
        );
        assert_eq!(s.keys_linger_ms, defaults.keys_linger_ms);
        assert_eq!((s.quality, s.fps, s.dir.as_str()), (Quality::Small, 60, "D:/Videos"));
        assert_eq!(s.lang, Some(Lang::En));
        assert!(parse("[meta]\nversion=2\n").newer_version);
    }

    #[test]
    fn render_round_trips_and_keeps_foreign_lines() {
        let mut s = Settings::default();
        s.hotkeys[2] = Hotkey::parse("Ctrl+Win+F5").unwrap();
        s.desktop_taskbar = true;
        s.keys_anchor = Anchor::MiddleLeft;
        s.keys_theme = Theme::Custom;
        s.keys_bg = 0x12AB34;
        s.keys_opacity = 55;
        s.quality = Quality::Small;
        s.dir = "D:/录屏".to_string();
        s.last_region = "a;b".to_string();
        let text = render(
            "; mine
[future]
key=value
",
            &s,
        );
        assert_eq!(parse(&text).settings, s);
        assert!(text.starts_with(
            "; mine
[future]
key=value
"
        ));
        assert_eq!(render(&text, &s), text);
        assert_eq!(
            render("\u{feff}[meta]\nversion=1\n", &s),
            render("[meta]\nversion=1\n", &s)
        );
    }

    #[test]
    fn set_value_keeps_other_lines() {
        let text = "; mine\r\n[output]\r\nfps=60\r\n\r\n[state]\r\nlast_region=old\r\n";
        assert_eq!(
            set_value(text, "state", "last_region", "new"),
            "; mine\r\n[output]\r\nfps=60\r\n\r\n[state]\r\nlast_region=new\r\n"
        );
        assert_eq!(
            set_value("[output]\nfps=60\n\n[keys]\nmax=5\n", "output", "dir", "D:/v"),
            "[output]\nfps=60\ndir=D:/v\n\n[keys]\nmax=5\n"
        );
        assert_eq!(set_value("", "state", "last_region", "x"), "[state]\nlast_region=x\n");
        assert_eq!(
            set_value("[meta]\nversion=1", "state", "k", "v"),
            "[meta]\nversion=1\n\n[state]\nk=v\n"
        );
    }
}
