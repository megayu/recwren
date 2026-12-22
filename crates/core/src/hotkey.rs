//! Hotkey text format shared by the INI file, the settings window and `RegisterHotKey`.
//!
//! Text form is `Ctrl+Win+M`: modifiers in the order Ctrl, Alt, Shift, Win, then one key.
//! At least one modifier is required.

use std::fmt;

/// Modifier bits use the `RegisterHotKey` `MOD_*` values so they can be passed through directly.
pub const ALT: u8 = 0x1;
pub const CTRL: u8 = 0x2;
pub const SHIFT: u8 = 0x4;
pub const WIN: u8 = 0x8;

const MODIFIER_NAMES: [(u8, &str); 4] = [(CTRL, "Ctrl"), (ALT, "Alt"), (SHIFT, "Shift"), (WIN, "Win")];

/// Named keys and their Windows virtual-key codes.
const NAMED_KEYS: [(&str, u16); 14] = [
    ("Space", 0x20),
    ("Enter", 0x0D),
    ("Tab", 0x09),
    ("Insert", 0x2D),
    ("Delete", 0x2E),
    ("Home", 0x24),
    ("End", 0x23),
    ("PageUp", 0x21),
    ("PageDown", 0x22),
    ("Left", 0x25),
    ("Up", 0x26),
    ("Right", 0x27),
    ("Down", 0x28),
    ("Pause", 0x13),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hotkey {
    pub mods: u8,
    /// Windows virtual-key code of the non-modifier key.
    pub vk: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Desktop,
    Window,
    Region,
}

impl Action {
    pub const ALL: [Action; 3] = [Action::Desktop, Action::Window, Action::Region];

    pub fn name(self) -> &'static str {
        match self {
            Action::Desktop => "desktop",
            Action::Window => "window",
            Action::Region => "region",
        }
    }

    pub fn default_hotkey(self) -> Hotkey {
        let key = match self {
            Action::Desktop => b'M',
            Action::Window => b'W',
            Action::Region => b'R',
        };
        Hotkey {
            mods: CTRL | ALT,
            vk: u16::from(key),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    Empty,
    UnknownKey(String),
    NoModifier,
    MultipleKeys,
    NoKey,
}

impl Hotkey {
    /// The hotkey for a key press with `mods` held, or None without Ctrl, Alt or Win, for a lone modifier or
    /// an unsupported key.
    pub fn from_keys(mods: u8, vk: u16) -> Option<Hotkey> {
        (mods & (CTRL | ALT | WIN) != 0 && key_name(vk).is_some()).then_some(Hotkey { mods, vk })
    }

    pub fn parse(text: &str) -> Result<Hotkey, ParseError> {
        if text.trim().is_empty() {
            return Err(ParseError::Empty);
        }
        let mut mods = 0u8;
        let mut vk = None;
        for part in text.split('+').map(str::trim) {
            if let Some(&(bit, _)) = MODIFIER_NAMES.iter().find(|(_, n)| n.eq_ignore_ascii_case(part)) {
                mods |= bit;
                continue;
            }
            let code = key_code(part).ok_or_else(|| ParseError::UnknownKey(part.to_string()))?;
            if vk.replace(code).is_some() {
                return Err(ParseError::MultipleKeys);
            }
        }
        let vk = vk.ok_or(ParseError::NoKey)?;
        if mods == 0 {
            return Err(ParseError::NoModifier);
        }
        Ok(Hotkey { mods, vk })
    }
}

fn key_code(name: &str) -> Option<u16> {
    let bytes = name.as_bytes();
    if bytes.len() == 1 && bytes[0].is_ascii_alphanumeric() {
        return Some(u16::from(bytes[0].to_ascii_uppercase()));
    }
    if let Some(n) = name.strip_prefix(['F', 'f']).and_then(|n| n.parse::<u16>().ok())
        && (1..=24).contains(&n)
    {
        return Some(0x70 + n - 1);
    }
    NAMED_KEYS
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(name))
        .map(|&(_, code)| code)
}

fn key_name(vk: u16) -> Option<String> {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => Some(char::from(vk as u8).to_string()),
        0x70..=0x87 => Some(format!("F{}", vk - 0x70 + 1)),
        _ => NAMED_KEYS
            .iter()
            .find(|&&(_, code)| code == vk)
            .map(|(n, _)| (*n).to_string()),
    }
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (bit, name) in MODIFIER_NAMES {
            if self.mods & bit != 0 {
                write!(f, "{name}+")?;
            }
        }
        match key_name(self.vk) {
            Some(name) => f.write_str(&name),
            None => write!(f, "VK{:02X}", self.vk),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_form_round_trips_and_rejects_invalid_input() {
        let ok = [
            ("Ctrl+Win+M", "Ctrl+Win+M"),
            ("win + ctrl + r", "Ctrl+Win+R"),
            ("Shift+Alt+F12", "Alt+Shift+F12"),
            ("Ctrl+PageUp", "Ctrl+PageUp"),
            ("Ctrl+7", "Ctrl+7"),
        ];
        for (input, canonical) in ok {
            let parsed = Hotkey::parse(input).unwrap();
            assert_eq!(parsed.to_string(), canonical, "{input}");
            assert_eq!(Hotkey::parse(canonical), Ok(parsed), "{input}");
        }
        let bad = [
            ("", ParseError::Empty),
            ("M", ParseError::NoModifier),
            ("Ctrl+Win", ParseError::NoKey),
            ("Ctrl+A+B", ParseError::MultipleKeys),
            ("Ctrl+F25", ParseError::UnknownKey("F25".into())),
        ];
        for (input, err) in bad {
            assert_eq!(Hotkey::parse(input), Err(err), "{input}");
        }
        let defaults: Vec<String> = Action::ALL.iter().map(|a| a.default_hotkey().to_string()).collect();
        assert_eq!(defaults, ["Ctrl+Alt+M", "Ctrl+Alt+W", "Ctrl+Alt+R"]);
    }
}
