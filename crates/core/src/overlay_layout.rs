//! Where the key bar sits in the video frame and how large it is.

use crate::geometry::Size;
use crate::settings::{Anchor, KeySize};

/// Keycap height in frame pixels: a share of the frame height, kept readable on small frames and
/// modest on huge ones.
pub fn cap_height(size: KeySize, frame: Size) -> i32 {
    let share = match size {
        KeySize::Small => 26,
        KeySize::Medium => 20,
        KeySize::Large => 15,
    };
    (frame.height as i32 / share).clamp(18, 160)
}

/// The first cap that still fits when caps of `widths` (oldest first) are laid out in one row of at
/// most `room` pixels with `gap` between them; older caps are dropped first.
pub fn first_fitting(widths: &[i32], gap: i32, room: i32) -> usize {
    let mut used = 0;
    for (i, w) in widths.iter().enumerate().rev() {
        let next = used + w + if used > 0 { gap } else { 0 };
        if next > room {
            return i + 1;
        }
        used = next;
    }
    0
}

/// Top-left of a `row` placed at `anchor` with `margin` from the frame edges.
pub fn place(anchor: Anchor, frame: Size, row: Size, margin: i32) -> (i32, i32) {
    let (fw, fh) = (frame.width as i32, frame.height as i32);
    let (rw, rh) = (row.width as i32, row.height as i32);
    let (col, line) = match anchor {
        Anchor::TopLeft => (0, 0),
        Anchor::TopCenter => (1, 0),
        Anchor::TopRight => (2, 0),
        Anchor::MiddleLeft => (0, 1),
        Anchor::Center => (1, 1),
        Anchor::MiddleRight => (2, 1),
        Anchor::BottomLeft => (0, 2),
        Anchor::BottomCenter => (1, 2),
        Anchor::BottomRight => (2, 2),
    };
    let at = |i, outer: i32, inner: i32| match i {
        0 => margin,
        1 => (outer - inner) / 2,
        _ => outer - inner - margin,
    };
    (at(col, fw, rw).max(0), at(line, fh, rh).max(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_the_oldest_caps_that_do_not_fit() {
        assert_eq!(first_fitting(&[10, 10, 10], 2, 34), 0);
        assert_eq!(first_fitting(&[10, 10, 10], 2, 33), 1);
        assert_eq!(first_fitting(&[50, 10], 2, 20), 1);
        assert_eq!(first_fitting(&[], 2, 20), 0);
    }

    #[test]
    fn places_rows_on_the_nine_grid() {
        let frame = Size::new(1000, 500);
        let row = Size::new(200, 40);
        assert_eq!(place(Anchor::BottomCenter, frame, row, 30), (400, 430));
        assert_eq!(place(Anchor::TopLeft, frame, row, 30), (30, 30));
        assert_eq!(place(Anchor::MiddleRight, frame, row, 30), (770, 230));
    }
}
