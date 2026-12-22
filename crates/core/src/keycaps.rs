//! The key bar drawn into the video: which keycaps are shown, their labels and repeat counts.
//!
//! Times are milliseconds since the recording started. Key codes are Windows virtual-key codes as
//! a low-level keyboard hook reports them (left and right modifiers are distinct).

use std::collections::VecDeque;

use crate::hotkey::{ALT, CTRL, Hotkey, SHIFT, WIN};

/// How long a released keycap takes to fade out after lingering.
pub const FADE_MS: u64 = 250;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Input {
    Down(u16),
    Up(u16),
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Cap {
    label: String,
    /// The key it belongs to; None for a cap of modifiers alone.
    key: Option<u16>,
    count: u32,
    released_at: Option<u64>,
}

/// A keycap as drawn: `alpha` is 1 until it starts fading.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub text: String,
    pub held: bool,
    pub alpha: f32,
}

pub struct Keycaps {
    caps: VecDeque<Cap>,
    /// The last cap shows modifiers held alone; the next key press turns it into a combination.
    pending: bool,
    mods: Vec<u16>,
    keys: Vec<u16>,
    /// Keys pressed as a hotkey; their repeats and release are ignored.
    hidden: Vec<u16>,
    hotkeys: Vec<Hotkey>,
    max: usize,
    linger_ms: u64,
}

fn modifier(vk: u16) -> Option<u8> {
    match vk {
        0x10 | 0xA0 | 0xA1 => Some(SHIFT),
        0x11 | 0xA2 | 0xA3 => Some(CTRL),
        0x12 | 0xA4 | 0xA5 => Some(ALT),
        0x5B | 0x5C => Some(WIN),
        _ => None,
    }
}

/// The label of a non-modifier key, or None for keys that are not shown.
pub fn key_name(vk: u16) -> Option<String> {
    let name = match vk {
        0x30..=0x39 | 0x41..=0x5A => return Some(char::from(vk as u8).to_string()),
        0x70..=0x87 => return Some(format!("F{}", vk - 0x6F)),
        0x60..=0x69 => return Some(format!("Num {}", vk - 0x60)),
        0x08 => "Backspace",
        0x09 => "Tab",
        0x0D => "Enter",
        0x13 => "Pause",
        0x14 => "Caps Lock",
        0x1B => "Esc",
        0x20 => "Space",
        0x21 => "PgUp",
        0x22 => "PgDn",
        0x23 => "End",
        0x24 => "Home",
        0x25 => "←",
        0x26 => "↑",
        0x27 => "→",
        0x28 => "↓",
        0x2C => "PrtSc",
        0x2D => "Insert",
        0x2E => "Delete",
        0x5D => "Menu",
        0x6A => "Num *",
        0x6B => "Num +",
        0x6D => "Num -",
        0x6E => "Num .",
        0x6F => "Num /",
        0x90 => "Num Lock",
        0x91 => "Scroll Lock",
        0xBA => ";",
        0xBB => "=",
        0xBC => ",",
        0xBD => "-",
        0xBE => ".",
        0xBF => "/",
        0xC0 => "`",
        0xDB => "[",
        0xDC => "\\",
        0xDD => "]",
        0xDE => "'",
        _ => return None,
    };
    Some(name.to_string())
}

impl Keycaps {
    /// `hotkeys` are never shown; `max` keycaps at most, each lingering `linger_ms` after release.
    pub fn new(hotkeys: &[Hotkey], max: u32, linger_ms: u32) -> Keycaps {
        Keycaps {
            caps: VecDeque::new(),
            pending: false,
            mods: Vec::new(),
            keys: Vec::new(),
            hidden: Vec::new(),
            hotkeys: hotkeys.to_vec(),
            max: max.max(1) as usize,
            linger_ms: u64::from(linger_ms),
        }
    }

    fn mod_bits(&self) -> u8 {
        self.mods.iter().filter_map(|&vk| modifier(vk)).fold(0, |a, b| a | b)
    }

    fn mod_label(&self) -> String {
        let bits = self.mod_bits();
        [(CTRL, "Ctrl"), (ALT, "Alt"), (SHIFT, "Shift"), (WIN, "Win")]
            .iter()
            .filter(|(bit, _)| bits & bit != 0)
            .map(|(_, name)| *name)
            .collect::<Vec<_>>()
            .join("+")
    }

    fn push(&mut self, cap: Cap) {
        self.caps.push_back(cap);
        while self.caps.len() > self.max {
            self.caps.pop_front();
        }
    }

    pub fn input(&mut self, input: Input, at: u64) {
        match input {
            Input::Down(vk) if modifier(vk).is_some() => {
                if self.mods.contains(&vk) {
                    return;
                }
                self.mods.push(vk);
                if !self.keys.is_empty() {
                    return;
                }
                let label = self.mod_label();
                match self.caps.back_mut() {
                    Some(cap) if self.pending => cap.label = label,
                    _ => {
                        self.push(Cap {
                            label,
                            key: None,
                            count: 1,
                            released_at: None,
                        });
                        self.pending = true;
                    }
                }
            }
            Input::Up(vk) if modifier(vk).is_some() => {
                self.mods.retain(|&m| m != vk);
                if self.pending && self.mods.is_empty() {
                    self.pending = false;
                    if let Some(cap) = self.caps.back_mut() {
                        cap.released_at = Some(at);
                    }
                }
            }
            Input::Down(vk) => {
                if self.hidden.contains(&vk) {
                    return;
                }
                if self.keys.contains(&vk) {
                    if let Some(cap) = self
                        .caps
                        .iter_mut()
                        .rev()
                        .find(|c| c.key == Some(vk) && c.released_at.is_none())
                    {
                        cap.count += 1;
                    }
                    return;
                }
                let combo = Hotkey {
                    mods: self.mod_bits(),
                    vk,
                };
                if self.hotkeys.contains(&combo) {
                    self.hidden.push(vk);
                    if std::mem::take(&mut self.pending) {
                        self.caps.pop_back();
                    }
                    return;
                }
                let Some(name) = key_name(vk) else {
                    return;
                };
                self.keys.push(vk);
                let label = match self.mod_label() {
                    mods if mods.is_empty() => name,
                    mods => format!("{mods}+{name}"),
                };
                let cap = Cap {
                    label,
                    key: Some(vk),
                    count: 1,
                    released_at: None,
                };
                match self.caps.back_mut() {
                    Some(last) if std::mem::take(&mut self.pending) => *last = cap,
                    _ => self.push(cap),
                }
            }
            Input::Up(vk) => {
                if let Some(i) = self.hidden.iter().position(|&k| k == vk) {
                    self.hidden.remove(i);
                    return;
                }
                self.keys.retain(|&k| k != vk);
                if let Some(cap) = self
                    .caps
                    .iter_mut()
                    .find(|c| c.key == Some(vk) && c.released_at.is_none())
                {
                    cap.released_at = Some(at);
                }
            }
        }
    }

    /// The keycaps to draw at `now`, oldest first; faded-out ones are dropped.
    pub fn shown(&mut self, now: u64) -> Vec<Shown> {
        let end = self.linger_ms + FADE_MS;
        let mut gone = 0;
        while self
            .caps
            .front()
            .is_some_and(|c| c.released_at.is_some_and(|r| now >= r + end))
        {
            self.caps.pop_front();
            gone += 1;
        }
        if gone > 0 && self.caps.is_empty() {
            self.pending = false;
        }
        // Held modifiers that may still become a hotkey stay hidden until a key or their release.
        let bits = self.mod_bits();
        let hide_last = self.pending && self.hotkeys.iter().any(|h| bits & !h.mods == 0);
        let visible = self.caps.len() - usize::from(hide_last);
        self.caps
            .iter()
            .take(visible)
            .filter(|c| c.released_at.is_none_or(|r| now < r + end))
            .map(|c| {
                let alpha = match c.released_at {
                    Some(r) if now > r + self.linger_ms => 1.0 - (now - r - self.linger_ms) as f32 / FADE_MS as f32,
                    _ => 1.0,
                };
                Shown {
                    text: if c.count > 1 {
                        format!("{} ×{}", c.label, c.count)
                    } else {
                        c.label.clone()
                    },
                    held: c.released_at.is_none(),
                    alpha,
                }
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CTRL_L: u16 = 0xA2;
    const SHIFT_L: u16 = 0xA0;
    const ALT_L: u16 = 0xA4;

    fn texts(caps: &mut Keycaps, now: u64) -> Vec<String> {
        caps.shown(now).into_iter().map(|s| s.text).collect()
    }

    fn tap(caps: &mut Keycaps, keys: &[u16], at: u64) {
        for &k in keys {
            caps.input(Input::Down(k), at);
        }
        for &k in keys.iter().rev() {
            caps.input(Input::Up(k), at);
        }
    }

    #[test]
    fn shows_keys_combinations_repeats_and_hides_hotkeys() {
        let hotkey = Hotkey {
            mods: CTRL | ALT,
            vk: 0x52,
        };
        type Case<'a> = (&'a str, &'a [&'a [u16]], &'a [&'a str]);
        let cases: [Case; 5] = [
            (
                "hello",
                &[&[0x48], &[0x45], &[0x4C], &[0x4C], &[0x4F]],
                &["H", "E", "L", "L", "O"],
            ),
            ("combination", &[&[CTRL_L, SHIFT_L, 0x5A]], &["Ctrl+Shift+Z"]),
            ("modifier alone", &[&[SHIFT_L]], &["Shift"]),
            ("hotkey", &[&[CTRL_L, ALT_L, 0x52]], &[]),
            ("unknown key", &[&[0xE7]], &[]),
        ];
        for (name, taps, expected) in cases {
            let mut caps = Keycaps::new(&[hotkey], 8, 2000);
            for keys in taps {
                tap(&mut caps, keys, 0);
            }
            assert_eq!(texts(&mut caps, 0), expected, "{name}");
        }

        let mut caps = Keycaps::new(&[hotkey], 8, 2000);
        caps.input(Input::Down(CTRL_L), 0);
        assert!(texts(&mut caps, 0).is_empty(), "Ctrl may still become the hotkey");
        caps.input(Input::Down(SHIFT_L), 0);
        assert_eq!(texts(&mut caps, 0), ["Ctrl+Shift"]);

        let mut caps = Keycaps::new(&[], 8, 2000);
        for _ in 0..37 {
            caps.input(Input::Down(0x41), 0);
        }
        let shown = caps.shown(0);
        assert_eq!((shown[0].text.as_str(), shown[0].held), ("A ×37", true));
        caps.input(Input::Up(0x41), 100);
        assert_eq!(caps.shown(2100)[0].alpha, 1.0);
        assert!(caps.shown(2100 + FADE_MS / 2)[0].alpha < 1.0);
        assert!(caps.shown(2100 + FADE_MS).is_empty());
    }

    /// B15: random key sequences keep the bar bounded and repeat counts honest, and it always clears.
    #[test]
    fn random_sequences_keep_invariants() {
        let keys = [0x41, 0x42, 0x43, 0x52, CTRL_L, SHIFT_L, ALT_L, 0xE7];
        let hotkey = Hotkey {
            mods: CTRL | ALT,
            vk: 0x52,
        };
        for seed in 1..=200u64 {
            let mut state = seed;
            let mut next = |n: u64| {
                state = state
                    .wrapping_mul(6364136223846793005)
                    .wrapping_add(1442695040888963407);
                (state >> 33) % n
            };
            let max = 1 + next(6) as u32;
            let mut caps = Keycaps::new(&[hotkey], max, 500);
            let mut down: Vec<u16> = Vec::new();
            let mut repeats = 0u32;
            for step in 0..300u64 {
                let key = keys[next(keys.len() as u64) as usize];
                let input = if down.contains(&key) && next(3) > 0 {
                    down.retain(|&k| k != key);
                    Input::Up(key)
                } else {
                    if down.contains(&key) {
                        repeats += 1;
                    } else {
                        down.push(key);
                    }
                    Input::Down(key)
                };
                caps.input(input, step * 10);
                let shown = caps.shown(step * 10);
                assert!(
                    shown.len() <= max as usize,
                    "seed {seed}: {} caps over {max}",
                    shown.len()
                );
                let counted: u32 = shown
                    .iter()
                    .filter_map(|s| s.text.rsplit_once(" ×"))
                    .map(|(_, n)| n.parse::<u32>().unwrap() - 1)
                    .sum();
                assert!(counted <= repeats, "seed {seed}: more repeats shown than pressed");
            }
            for key in down.drain(..) {
                caps.input(Input::Up(key), 3000);
            }
            assert!(
                caps.shown(3000 + 500 + FADE_MS).is_empty(),
                "seed {seed}: bar never cleared"
            );
        }
    }
}
