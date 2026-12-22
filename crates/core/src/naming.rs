//! Video file names: `2026-12-22_11-16-05_chrome.mp4`.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LocalTime {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

const MAX_LABEL_CHARS: usize = 40;

/// File stem for a recording; `label` is the app name or the localized "desktop"/"region".
pub fn file_stem(time: LocalTime, label: &str) -> String {
    let mut clean: String = label
        .chars()
        .map(|c| {
            if c.is_control() || "<>:\"/\u{5c}|?*".contains(c) {
                '_'
            } else {
                c
            }
        })
        .take(MAX_LABEL_CHARS)
        .collect();
    clean = clean.trim_matches([' ', '.']).to_string();
    let LocalTime {
        year,
        month,
        day,
        hour,
        minute,
        second,
    } = time;
    let stamp = format!("{year:04}-{month:02}-{day:02}_{hour:02}-{minute:02}-{second:02}");
    if clean.is_empty() {
        stamp
    } else {
        format!("{stamp}_{clean}")
    }
}

/// `<stem>.mp4`, or `<stem>_2.mp4`, `<stem>_3.mp4`... when the name is taken.
pub fn unique_file_name(stem: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut name = format!("{stem}.mp4");
    let mut n = 2;
    while taken(&name) {
        name = format!("{stem}_{n}.mp4");
        n += 1;
    }
    name
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let t = LocalTime {
            year: 2026,
            month: 12,
            day: 22,
            hour: 11,
            minute: 16,
            second: 5,
        };
        assert_eq!(file_stem(t, "chrome"), "2026-12-22_11-16-05_chrome");
        assert_eq!(file_stem(t, "桌面"), "2026-12-22_11-16-05_桌面");
        assert_eq!(file_stem(t, "a:b/c*?"), "2026-12-22_11-16-05_a_b_c__");
        assert_eq!(file_stem(t, " . "), "2026-12-22_11-16-05");
        assert_eq!(file_stem(t, &"x".repeat(100)).len(), 19 + 1 + MAX_LABEL_CHARS);
        let taken = ["s.mp4", "s_2.mp4"];
        assert_eq!(unique_file_name("s", |n| taken.contains(&n)), "s_3.mp4");
        assert_eq!(unique_file_name("t", |n| taken.contains(&n)), "t.mp4");
    }
}
